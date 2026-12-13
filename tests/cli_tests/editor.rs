//! The chat served to an editor over the protocol.

use super::*;

/// A stand-in editor using the SDK against the installed command in a private home.
#[cfg(unix)]
struct AcpEditor {
    agent: telmoni::acp::Agent,
    inbox: std::sync::mpsc::Receiver<telmoni::acp::Incoming>,
    session: String,
    text: String,
    preview: Vec<String>,
    tools: Vec<String>,
}

#[cfg(unix)]
fn editor_mcp(sandbox: &Sandbox) -> telmoni::acp::protocol::McpServer {
    use telmoni::acp::protocol::{EnvVariable, McpServer, McpServerStdio};
    McpServer::Stdio(
        McpServerStdio::new("fixture", sandbox.root.join("fixture-mcp"))
            .args(vec!["--stdio".into()])
            .env(vec![EnvVariable::new("FIXTURE", "editor")]),
    )
}

#[cfg(unix)]
impl AcpEditor {
    fn open(sandbox: &Sandbox, path: &str) -> (Self, String, telmoni::acp::Offer) {
        use telmoni::acp;
        let (send, inbox) = std::sync::mpsc::channel();
        let mut args = vec![
            "-i".into(),
            format!("HOME={}", sandbox.home().display()),
            format!("PATH={path}"),
        ];
        args.extend(profile().and_then(|(name, file)| Some(format!("{name}={}", file.to_str()?))));
        args.extend([env!("CARGO_BIN_EXE_telmoni").into(), "acp".into()]);
        let agent = acp::Agent::start(
            std::path::Path::new("/usr/bin/env"),
            &args,
            &sandbox.work(),
            None,
            move |event| {
                let _ = send.send(event);
            },
        )
        .unwrap();
        let mut editor = Self {
            agent,
            inbox,
            session: String::new(),
            text: String::new(),
            preview: Vec::new(),
            tools: Vec::new(),
        };
        let started = acp::started(editor.call(acp::initialize(), None, None).unwrap()).unwrap();
        assert_eq!(started.protocol_version, acp::PROTOCOL_VERSION);
        let request = acp::protocol::NewSessionRequest::new(sandbox.work())
            .mcp_servers(vec![editor_mcp(sandbox)]);
        let opened = acp::opened(
            editor
                .call(
                    acp::protocol::ClientRequest::NewSessionRequest(request),
                    None,
                    None,
                )
                .unwrap(),
        )
        .unwrap();
        editor.session = opened.session_id.to_string();
        let (selector, models) = acp::models(opened.config_options.as_ref().unwrap()).unwrap();
        (editor, selector, models)
    }

    fn call(
        &mut self,
        request: telmoni::acp::protocol::ClientRequest,
        mut permission: Option<telmoni::acp::protocol::PermissionOptionKind>,
        mut cancel_after: Option<&str>,
    ) -> Result<telmoni::acp::Answer, telmoni::acp::RpcError> {
        use telmoni::acp::{self, Incoming, protocol};
        self.text.clear();
        self.preview.clear();
        self.tools.clear();
        let id = self.agent.request(request).unwrap();
        loop {
            match self
                .inbox
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
            {
                Incoming::Response {
                    id: answered,
                    result,
                } => {
                    assert_eq!(answered, id);
                    assert!(
                        permission.is_none(),
                        "editor received no permission request"
                    );
                    assert!(cancel_after.is_none(), "turn ended before cancellation");
                    return result;
                }
                Incoming::Update(update) => {
                    match *update {
                        protocol::SessionUpdate::AgentMessageChunk(chunk) => {
                            if let protocol::ContentBlock::Text(content) = chunk.content {
                                self.text.push_str(&content.text);
                            }
                        }
                        protocol::SessionUpdate::ToolCall(call) => {
                            self.tools.push(call.tool_call_id.to_string());
                        }
                        protocol::SessionUpdate::ToolCallUpdate(call) => {
                            self.tools.push(call.tool_call_id.to_string());
                        }
                        _ => {}
                    }
                    if cancel_after.is_some_and(|marker| self.text.contains(marker)) {
                        self.agent.notify(acp::cancel(&self.session)).unwrap();
                        cancel_after = None;
                    }
                }
                Incoming::Permission { id, request } => {
                    assert_eq!(request.session_id.to_string(), self.session);
                    self.tools.push(request.tool_call.tool_call_id.to_string());
                    for part in request.tool_call.fields.content.iter().flatten() {
                        if let protocol::ToolCallContent::Content(part) = part
                            && let protocol::ContentBlock::Text(text) = &part.content
                        {
                            self.preview.push(text.text.clone());
                        }
                    }
                    let kind = permission.take().expect("unexpected permission request");
                    let option = request
                        .options
                        .iter()
                        .find(|option| option.kind == kind)
                        .unwrap();
                    self.agent
                        .respond(&id, acp::selected(&option.option_id.to_string()))
                        .unwrap();
                }
                Incoming::SignIn(_) => {}
                Incoming::Inserted(_)
                | Incoming::Expired(_)
                | Incoming::Revised(_)
                | Incoming::Withdrawn(_) => {
                    panic!("a v1 editor received an internal v2 event")
                }
                Incoming::IncompleteUsage(_) => {
                    panic!("a v1 editor received a partial usage update")
                }
                Incoming::Closed => panic!("telmoni acp closed before it answered"),
            }
        }
    }

    fn choose(
        &mut self,
        selector: &str,
        model: &str,
        permission: Option<telmoni::acp::protocol::PermissionOptionKind>,
    ) -> String {
        use telmoni::acp;
        let acp::Answer::Options(options) = self
            .call(
                acp::set_option(&self.session, selector, model),
                permission,
                None,
            )
            .unwrap()
        else {
            panic!("expected the updated model selection")
        };
        acp::models(&options).unwrap().1.current
    }

    fn turn(
        &mut self,
        text: &str,
        permission: Option<telmoni::acp::protocol::PermissionOptionKind>,
        cancel_after: Option<&str>,
    ) -> telmoni::acp::protocol::StopReason {
        use telmoni::acp;
        let acp::Answer::Turn(turn) = self
            .call(acp::prompt(&self.session, [text]), permission, cancel_after)
            .unwrap()
        else {
            panic!("expected the end of the turn")
        };
        turn.stop_reason
    }
}

/// Overlapping IDs force the editor to distinguish workers and reused sessions.
#[cfg(unix)]
fn editor_agent(name: &str) -> Vec<support::Step> {
    use serde_json::json;
    use support::{Step, chunk, done, expect, expect_all, offering, shell, update};

    let fast = format!("{name} Fast");
    let slow = format!("{name} Slow");
    let unavailable = format!("{name} Unavailable");
    let options = |current| {
        offering(
            current,
            &[
                ("fast", &fast),
                ("slow", &slow),
                ("unavailable", &unavailable),
            ],
        )
    };
    let reply = |result| Step::Send(json!({"jsonrpc": "2.0", "id": 1, "result": result}));
    let mut capabilities = json!({"sessionCapabilities": {"options": {}}});
    if name == "Primary" {
        capabilities["auth"] = json!({"status": {}});
    }
    vec![
        expect("initialize"),
        reply(
            json!({"protocolVersion": 1, "agentInfo": {"name": name, "version": "1"},
            "agentCapabilities": capabilities}),
        ),
        shell("while IFS= read -r line; do"),
        shell(r#"eval "id1=\$id$asked"; case "$line" in"#),
        shell(r#"*'"method":"auth/status"'*)"#),
        reply(json!({"state": "not_required"})),
        shell(r#";; *'"method":"session/options"'*)"#),
        reply(json!({"configOptions": options("fast")})),
        shell(r#";; *'"method":"session/new"'*) seen= ;"#),
        shell(&format!("printf '%s\\n' \"$$\" >> '{name}.pids'")),
        shell(&format!("printf '%s\\n' \"$line\" > '{name}.session'")),
        reply(json!({"sessionId": "s1", "configOptions": options("fast")})),
        shell(r#";; *'"method":"session/set_config_option"'*) case "$line" in"#),
        shell(r#"*'"value":"slow"'*)"#),
        reply(json!({"configOptions": options("slow")})),
        shell(r#";; *'"value":"fast"'*)"#),
        reply(json!({"configOptions": options("fast")})),
        shell(r#";; *'"value":"unavailable"'*)"#),
        Step::Send(
            json!({"jsonrpc": "2.0", "id": 1, "error": {"code": -32602, "message": "Model unavailable"}}),
        ),
        shell(";; *) exit 12;; esac"),
        shell(r#";; *'"method":"session/prompt"'*)"#),
        shell(&format!("printf '%s\\n' \"$line\" >> '{name}.prompts'")),
        shell(r#"case "$line" in *'"text":"wait here"'*)"#),
        chunk("Ready for cancel"),
        expect_all(&[r#""method":"session/cancel""#, r#""sessionId":"s1""#]),
        done(1, "cancelled"),
        shell(r#";; *'"text":"ask permission"'*)"#),
        update(
            "tool_call",
            json!({"toolCallId": "tool", "title": "Read fixture", "status": "pending"}),
        ),
        Step::Send(
            json!({"jsonrpc": "2.0", "id": "ask", "method": "session/request_permission",
            "params": {"sessionId": "s1", "toolCall": {"toolCallId": "tool", "title": "Read fixture"},
                "options": [{"optionId": "allow-local", "name": "Read", "kind": "allow_once"}]}}),
        ),
        expect_all(&[r#""id":"ask""#, r#""optionId":"allow-local""#]),
        update(
            "tool_call_update",
            json!({"toolCallId": "tool", "status": "completed"}),
        ),
        chunk("Permission received"),
        done(1, "end_turn"),
        shell(r#";; *) if [ -z "$seen" ]; then"#),
        chunk(&format!("{name} first")),
        shell("else"),
        chunk(&format!("{name} continuing")),
        shell("fi; seen=yes"),
        done(1, "end_turn"),
        shell(";; esac ;; *) exit 13;; esac; done"),
    ]
}

#[cfg(unix)]
fn two_editor_agents(sandbox: &Sandbox) -> String {
    let path = added_agent(sandbox, &editor_agent("Primary"));
    let other = sandbox.root.join("other");
    support::plant_agent(&other, &editor_agent("Other"));
    let added = sandbox.run(
        &[
            "agent",
            "add",
            "other",
            "--command",
            other.to_str().unwrap(),
        ],
        &[("PATH", &path)],
    );
    assert!(added.status.success(), "{}", stderr(&added));
    path
}

#[cfg(unix)]
fn offered_model<'a>(models: &'a telmoni::acp::Offer, name: &str) -> &'a str {
    models
        .choices
        .iter()
        .find(|choice| choice.name.contains(name))
        .unwrap_or_else(|| panic!("missing {name} in {models:?}"))
        .id
        .as_str()
}

/// A v2 worker receives the editor's stdio server and exposes its grouped model selector.
#[cfg(unix)]
#[test]
fn a_second_version_worker_receives_editor_servers_and_returns_grouped_models() {
    use support::{Step, expect, expect_all};
    let sandbox = Sandbox::new();
    install_stand_in(
        &sandbox,
        vec![
            expect(r#""protocolVersion":2"#),
            Step::Send(serde_json::json!({"jsonrpc":"2.0","id":1,"result":{
                "protocolVersion":2, "info":{"name":"Fixture","version":"1"},
                "capabilities":{"session":{"mcp":{"stdio":{}}}}
            }})),
            expect_all(&[
                r#""method":"session/new""#,
                r#""type":"stdio""#,
                r#""name":"fixture""#,
                sandbox.root.join("fixture-mcp").to_str().unwrap(),
                r#""args":["--stdio"]"#,
                r#""name":"FIXTURE""#,
                r#""value":"editor""#,
            ]),
            Step::Send(
                serde_json::json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","configOptions":[
                    {"configId":"model", "category":"model", "type":"select", "currentValue":"small", "name":"Model",
                     "options":[{"groupId":"local", "name":"Local", "options":[{"value":"small","name":"Small"}]}]}]
                }}),
            ),
            Step::UntilInputCloses,
        ],
    );
    let (_editor, _selector, models) = AcpEditor::open(&sandbox, "");
    assert_eq!(models.current, offered_model(&models, "Small"));
}

/// An expired worker must be selected again before the editor can send another prompt.
#[cfg(unix)]
#[test]
fn a_second_version_editor_worker_restarts_after_ignoring_cancellation() {
    use serde_json::json;
    use support::{Step, expect, expect_all, shell, update};
    use telmoni::acp::{self, protocol::PermissionOptionKind::AllowOnce};
    let sandbox = Sandbox::new();
    let receipt = || Step::Send(json!({"jsonrpc":"2.0","id":3,"result":{"messageId":"user"}}));
    let text = |answer: &str| {
        update(
            "agent_message_chunk",
            json!({"messageId":"reply","content":{"type":"text","text":answer}}),
        )
    };
    let path = added_agent(
        &sandbox,
        &[
            expect(r#""protocolVersion":2"#),
            Step::Send(json!({"jsonrpc":"2.0","id":1,"result":{
                "protocolVersion":2,"info":{"name":"Fixture","version":"1"},
                "capabilities":{"session":{"mcp":{"stdio":{}}}}
            }})),
            expect(r#""method":"session/new""#),
            Step::Send(json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}})),
            shell("if [ ! -f first-stopped ]; then"),
            expect(r#""text":"first task""#),
            receipt(),
            text("waiting for cancellation"),
            expect(r#""method":"session/cancel""#),
            shell("if IFS= read -r line; then exit 1; fi; : > first-stopped"),
            shell("else"),
            expect_all(&[
                "first task",
                "waiting for cancellation",
                r#""text":"continue""#,
            ]),
            receipt(),
            text("replacement finished"),
            update(
                "state_update",
                json!({"state":"idle","stopReason":"end_turn"}),
            ),
            Step::UntilInputCloses,
            shell("fi"),
        ],
    );
    let (mut editor, selector, models) = AcpEditor::open(&sandbox, &path);
    let first = acp::prompt(&editor.session, ["first task"]);
    let expired = editor
        .call(first, None, Some("waiting for cancellation"))
        .unwrap_err();
    assert!(expired.message.contains("deadline"), "{expired:?}");
    let unrouted = acp::prompt(&editor.session, ["do not send"]);
    let stopped = editor.call(unrouted, None, None).unwrap_err();
    assert!(stopped.message.contains("select an agent"), "{stopped:?}");
    let worker = &models.current;
    assert_eq!(editor.choose(&selector, worker, Some(AllowOnce)), *worker);
    assert!(editor.preview.iter().any(|block| block.contains("first task")
        && block.contains("waiting for cancellation")));
    assert_eq!(
        editor.turn("continue", None, None),
        acp::protocol::StopReason::EndTurn
    );
    assert!(
        editor.text.contains("replacement finished"),
        "{}",
        editor.text
    );
}

/// One editor session keeps both agents' sessions through model changes and approved handovers.
#[cfg(unix)]
#[test]
fn acp_model_picker_changes_agents_in_one_editor_session() {
    use telmoni::acp::protocol::{
        PermissionOptionKind::{AllowOnce, RejectOnce},
        StopReason::EndTurn,
    };
    let sandbox = Sandbox::new();
    let path = two_editor_agents(&sandbox);
    let (mut editor, selector, models) = AcpEditor::open(&sandbox, &path);
    let primary_fast = offered_model(&models, "Primary Fast");
    let primary_slow = offered_model(&models, "Primary Slow");
    let other_fast = offered_model(&models, "Other Fast");
    let other_unavailable = offered_model(&models, "Other Unavailable");
    assert_ne!(primary_fast, other_fast);
    assert_eq!(models.current, primary_fast);
    assert_eq!(editor.turn("first task", None, None), EndTurn);
    assert!(editor.text.contains("Primary first"), "{}", editor.text);
    assert_eq!(
        editor.turn("ask permission", Some(AllowOnce), None),
        EndTurn
    );
    let [primary_tool, asked, completed] = editor.tools.as_slice() else {
        panic!("{:?}", editor.tools)
    };
    assert_eq!(primary_tool, asked);
    assert_eq!(primary_tool, completed);
    let primary_tool = primary_tool.clone();
    assert_eq!(editor.choose(&selector, primary_slow, None), primary_slow);
    assert_eq!(
        editor.choose(&selector, other_fast, Some(RejectOnce)),
        primary_slow
    );
    assert_eq!(editor.turn("still here", None, None), EndTurn);
    assert!(
        editor.text.contains("Primary continuing"),
        "{}",
        editor.text
    );
    let other_prompts = sandbox.work().join("Other.prompts");
    assert!(!other_prompts.exists());
    let refused = editor.call(
        telmoni::acp::set_option(&editor.session, &selector, other_unavailable),
        Some(AllowOnce),
        None,
    );
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(editor.turn("stay after failed switch", None, None), EndTurn);
    assert!(
        editor.text.contains("Primary continuing"),
        "{}",
        editor.text
    );
    assert_eq!(
        editor.choose(&selector, other_fast, Some(AllowOnce)),
        other_fast
    );
    assert!(!other_prompts.exists());
    let preview = editor.preview.clone();
    assert!(
        preview.iter().any(|text| text.contains("first task")),
        "{preview:?}"
    );
    assert_eq!(editor.turn("take over", None, None), EndTurn);
    assert!(editor.text.contains("Other first"), "{}", editor.text);
    let received = std::fs::read_to_string(other_prompts).unwrap();
    let call: serde_json::Value = serde_json::from_str(&received).unwrap();
    let blocks = call["params"]["prompt"].as_array().unwrap();
    let delivered: Vec<_> = blocks
        .iter()
        .map(|block| block["text"].as_str().unwrap())
        .collect();
    let mut expected = preview.iter().map(String::as_str).collect::<Vec<_>>();
    expected.push("take over");
    assert_eq!(delivered, expected);
    assert_eq!(
        editor.turn("ask permission", Some(AllowOnce), None),
        EndTurn
    );
    let [other_tool, asked, completed] = editor.tools.as_slice() else {
        panic!("{:?}", editor.tools)
    };
    assert_eq!(other_tool, asked);
    assert_eq!(other_tool, completed);
    assert_ne!(primary_tool, *other_tool);
    assert_eq!(
        editor.choose(&selector, primary_slow, Some(AllowOnce)),
        primary_slow
    );
    assert_eq!(editor.turn("back again", None, None), EndTurn);
    assert!(
        editor.text.contains("Primary continuing"),
        "{}",
        editor.text
    );
    for name in ["Primary", "Other"] {
        let raw = std::fs::read(sandbox.work().join(format!("{name}.session"))).unwrap();
        let message: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        let opened: telmoni::acp::protocol::NewSessionRequest =
            serde_json::from_value(message["params"].clone()).unwrap();
        assert_eq!(opened.mcp_servers, vec![editor_mcp(&sandbox)]);
    }
}

/// Losing the selected agent leaves the editor open and requires consent to reuse or restart a peer.
#[cfg(unix)]
#[test]
fn acp_recovers_a_stopped_agent_in_the_same_editor_thread() {
    use telmoni::acp::{
        self, Incoming,
        protocol::{PermissionOptionKind::AllowOnce, SessionUpdate, StopReason::EndTurn},
    };
    let sandbox = Sandbox::new();
    let path = two_editor_agents(&sandbox);
    let (mut editor, selector, models) = AcpEditor::open(&sandbox, &path);
    let other = offered_model(&models, "Other Fast");
    assert_eq!(editor.turn("primary assignment", None, None), EndTurn);
    assert_eq!(editor.choose(&selector, other, Some(AllowOnce)), other);
    assert_eq!(editor.turn("other assignment", None, None), EndTurn);
    assert!(editor.text.contains("Other first"), "{}", editor.text);

    let read = |name: &str| std::fs::read_to_string(sandbox.work().join(name)).unwrap();
    let first_pid = read("Primary.pids");
    let first_prompts = read("Primary.prompts");
    let second_pid = read("Other.pids");
    let second_prompts = read("Other.prompts");
    let pid = nix::unistd::Pid::from_raw(second_pid.trim().parse().unwrap());
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).unwrap();

    let models = loop {
        match editor
            .inbox
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap()
        {
            Incoming::Update(update) => {
                if let SessionUpdate::ConfigOptionUpdate(options) = *update {
                    let (_, models) = acp::models(&options.config_options).unwrap();
                    if models.current != other {
                        break models;
                    }
                }
            }
            unexpected => {
                panic!("unexpected event after the selected agent exited: {unexpected:?}")
            }
        }
    };
    let first = offered_model(&models, "Primary Fast");
    let other = offered_model(&models, "Other Fast");
    assert_ne!(models.current, first);
    assert_ne!(models.current, other);
    assert!(
        editor
            .call(acp::prompt(&editor.session, ["unrouted"]), None, None)
            .is_err()
    );
    assert_eq!(read("Primary.prompts"), first_prompts);
    assert_eq!(read("Other.prompts"), second_prompts);

    assert_eq!(editor.choose(&selector, first, Some(AllowOnce)), first);
    assert!(
        editor
            .preview
            .iter()
            .any(|block| block.contains("other assignment") && block.contains("Other first")),
        "{:?}",
        editor.preview
    );
    assert_eq!(read("Primary.prompts"), first_prompts);
    assert_eq!(editor.turn("recover on primary", None, None), EndTurn);
    assert!(
        editor.text.contains("Primary continuing"),
        "{}",
        editor.text
    );
    assert_eq!(read("Primary.pids"), first_pid);

    assert_eq!(editor.choose(&selector, other, Some(AllowOnce)), other);
    assert!(
        editor
            .preview
            .iter()
            .any(|block| block.contains("primary assignment")
                && block.contains("recover on primary")),
        "{:?}",
        editor.preview
    );
    assert_eq!(read("Other.prompts"), second_prompts);
    assert_eq!(editor.turn("start freshly", None, None), EndTurn);
    assert!(editor.text.contains("Other first"), "{}", editor.text);
    let pids = read("Other.pids");
    let pids: Vec<_> = pids.lines().collect();
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1]);
}

/// An editor disconnect preserves streamed text and the uncertain delivery of an in-flight handover.
#[cfg(unix)]
#[test]
fn acp_records_an_interrupted_handover_when_the_editor_disconnects() {
    use telmoni::acp::{
        self, Incoming,
        protocol::{
            ContentBlock, PermissionOptionKind::AllowOnce, SessionUpdate, StopReason::EndTurn,
        },
    };
    let sandbox = Sandbox::new();
    let path = two_editor_agents(&sandbox);
    let (mut editor, selector, models) = AcpEditor::open(&sandbox, &path);
    let other = offered_model(&models, "Other Fast");
    assert_eq!(editor.turn("work to hand over", None, None), EndTurn);
    assert_eq!(editor.choose(&selector, other, Some(AllowOnce)), other);
    editor
        .agent
        .request(acp::prompt(&editor.session, ["wait here"]))
        .unwrap();
    loop {
        let event = editor
            .inbox
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let Incoming::Update(update) = event else {
            panic!("turn ended before the partial reply: {event:?}")
        };
        if let SessionUpdate::AgentMessageChunk(chunk) = *update
            && let ContentBlock::Text(part) = chunk.content
            && part.text == "Ready for cancel"
        {
            break;
        }
    }
    editor.agent.stop();
    let records: Vec<_> = std::fs::read_dir(sandbox.telmoni_dir().join("chats"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    let [record] = records.as_slice() else {
        panic!("{records:?}")
    };
    let raw = std::fs::read_to_string(record).unwrap();
    let rows: Vec<serde_json::Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let reply = rows
        .iter()
        .find(|row| row["by"] == "other" && row["text"] == "Ready for cancel")
        .unwrap_or_else(|| panic!("{raw}"));
    assert_eq!(reply["stopped"], "cancelled", "{raw}");
    let last_stage = rows.iter().rev().find_map(|row| row.get("stage")).unwrap();
    assert_eq!(last_stage, "sending", "{raw}");
}

/// A tool approval and cancellation travel both ways; an idle cancellation leaves the next turn usable.
#[cfg(unix)]
#[test]
fn acp_editor_permissions_and_cancellation_reach_the_active_agent() {
    use telmoni::acp::{
        self,
        protocol::{PermissionOptionKind::AllowOnce, StopReason},
    };
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &editor_agent("Primary"));
    let (mut editor, _, _) = AcpEditor::open(&sandbox, &path);
    assert_eq!(
        editor.turn("ask permission", Some(AllowOnce), None),
        StopReason::EndTurn
    );
    assert!(
        editor.text.contains("Permission received"),
        "{}",
        editor.text
    );
    assert_eq!(
        editor.turn("wait here", None, Some("Ready for cancel")),
        StopReason::Cancelled
    );
    editor.agent.notify(acp::cancel(&editor.session)).unwrap();
    assert_eq!(
        editor.turn("still available", None, None),
        StopReason::EndTurn
    );
    assert!(editor.text.contains("Primary first"), "{}", editor.text);
}

/// Two live editor threads can prompt, close and disconnect independently in one ACP connection.
#[cfg(unix)]
#[test]
fn acp_keeps_concurrent_editor_sessions_and_their_records_separate() {
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let sandbox = Sandbox::new();
    let path = two_editor_agents(&sandbox);
    let mut child = Ended(
        sandbox
            .command(&["acp"], &[("PATH", &path)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut input = child.0.stdin.take().unwrap();
    let stdout = child.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let message = serde_json::from_str(&line.unwrap()).unwrap();
            if tx.send(message).is_err() {
                return;
            }
        }
    });
    let mut send = |id: Option<u64>, method: &str, params: Value| {
        let mut message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        if let Some(id) = id {
            message["id"] = json!(id);
        }
        writeln!(input, "{message}").unwrap();
        input.flush().unwrap();
    };
    let receive = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let response = |id: u64, session: &str| {
        let mut text = String::new();
        loop {
            let m = receive();
            if m["id"] == id {
                assert!(m.get("result").is_some(), "{m}");
                return (m["result"].clone(), text);
            }
            assert_eq!(m["method"], "session/update", "{m}");
            assert_eq!(m["params"]["sessionId"], session, "{m}");
            if let Some(chunk) = m["params"]["update"]["content"]["text"].as_str() {
                text.push_str(chunk);
            }
        }
    };
    send(
        Some(1),
        "initialize",
        json!({"protocolVersion": 1, "clientCapabilities": {}}),
    );
    let (started, _) = response(1, "");
    assert!(
        started["agentCapabilities"]["sessionCapabilities"]["close"].is_object(),
        "{started}"
    );
    for id in [2, 3] {
        send(
            Some(id),
            "session/new",
            json!({"cwd": sandbox.work(), "mcpServers": []}),
        );
    }
    let mut sessions = [String::new(), String::new()];
    for _ in 0..2 {
        let opened = receive();
        let index = match opened["id"].as_u64() {
            Some(2) => 0,
            Some(3) => 1,
            _ => panic!("{opened}"),
        };
        sessions[index] = opened["result"]["sessionId"].as_str().unwrap().to_owned();
    }
    let [first, second] = &sessions;
    assert!(!first.is_empty() && !second.is_empty());
    assert_ne!(first, second);
    let prompt = |session: &str, text: &str| json!({"sessionId": session, "prompt": [{"type": "text", "text":text}]});
    send(Some(4), "session/prompt", prompt(first, "wait here"));
    loop {
        let m = receive();
        assert_eq!(m["params"]["sessionId"], *first, "{m}");
        if m["params"]["update"]["content"]["text"] == "Ready for cancel" {
            break;
        }
    }
    // Cancelling a switch in the other thread must withdraw only its approval.
    send(
        Some(8),
        "session/set_config_option",
        json!({"sessionId": second, "configId": "model", "value": "other/fast"}),
    );
    let approval = receive();
    assert_eq!(approval["method"], "session/request_permission");
    assert_eq!(approval["params"]["sessionId"], *second);
    send(None, "session/cancel", json!({"sessionId": second}));
    let mut notices = [receive(), receive()];
    if notices[0]["method"] == "session/update" {
        notices.swap(0, 1);
    }
    let [withdrawn, failed] = notices;
    assert_eq!(withdrawn["method"], "$/cancel_request");
    assert_eq!(withdrawn["params"]["requestId"], approval["id"]);
    assert_eq!(failed["method"], "session/update");
    assert_eq!(failed["params"]["sessionId"], *second);
    let update = &failed["params"]["update"];
    let tool = &approval["params"]["toolCall"];
    assert_eq!(update["toolCallId"], tool["toolCallId"]);
    assert_eq!(update["status"], "failed");
    let (kept, _) = response(8, second);
    assert_eq!(kept["configOptions"][0]["currentValue"], "opencode/fast");
    send(
        Some(5),
        "session/prompt",
        prompt(second, "second thread only"),
    );
    let (completed, text) = response(5, second);
    assert_eq!(completed["stopReason"], "end_turn");
    assert!(text.contains("Primary first"), "{text}");
    send(Some(6), "session/close", json!({"sessionId": second}));
    response(6, second);
    send(None, "session/cancel", json!({"sessionId": first}));
    assert_eq!(response(4, first).0["stopReason"], "cancelled");
    send(
        Some(7),
        "session/prompt",
        prompt(first, "first thread only"),
    );
    let (completed, text) = response(7, first);
    assert_eq!(completed["stopReason"], "end_turn");
    assert!(text.contains("Primary first"), "{text}");
    drop(input);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "editor EOF did not stop telmoni acp"
        );
        std::thread::yield_now();
    }
    let processes = std::fs::read_to_string(sandbox.work().join("Primary.pids")).unwrap();
    assert_eq!(processes.lines().count(), 2);
    for process in processes.lines() {
        let pid = nix::unistd::Pid::from_raw(process.parse().unwrap());
        assert_eq!(
            nix::sys::signal::kill(pid, None),
            Err(nix::errno::Errno::ESRCH)
        );
    }
    let records: Vec<_> = std::fs::read_dir(sandbox.telmoni_dir().join("chats"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    for (needle, other) in [
        ("first thread only", "second thread only"),
        ("second thread only", "first thread only"),
    ] {
        let record = records
            .iter()
            .find(|record| record.contains(needle))
            .unwrap();
        assert!(!record.contains(other), "{record}");
    }
}

/// A v2 permission withdrawal targets the correct request on the editor's v1 connection.
#[cfg(unix)]
#[test]
fn a_second_version_worker_withdraws_its_editor_permission() {
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    use support::{Step, expect, expect_all};
    let sandbox = Sandbox::new();
    let path = added_agent(
        &sandbox,
        &[
            expect(r#""protocolVersion":2"#),
            Step::Send(json!({"jsonrpc":"2.0","id":1,"result":{
            "protocolVersion":2, "info":{"name":"Fixture","version":"1"},"capabilities":{}}})),
            expect(r#""method":"session/new""#),
            Step::Send(json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}})),
            expect(r#""method":"session/prompt""#),
            Step::Send(json!({"jsonrpc":"2.0","id":3,"result":{"messageId":"user"}})),
            support::update("state_update", json!({"state":"running"})),
            Step::Send(
                json!({"jsonrpc":"2.0","id":"child","method":"session/request_permission",
            "params":{"sessionId":"s1","title":"May I?","options":[{"optionId":"ok","name":"Yes","kind":"allow_once"}]}}),
            ),
            Step::Send(
                json!({"jsonrpc":"2.0","method":"$/cancel_request","params":{"requestId":"child"}}),
            ),
            expect_all(&[r#""id":"child""#, r#""outcome":"cancelled""#]),
            support::update(
                "agent_message",
                json!({"messageId":"answer","content":[{"type":"text","text":"original"}]}),
            ),
            support::update(
                "agent_message",
                json!({"messageId":"answer","content":[{"type":"text","text":"corrected"}]}),
            ),
            support::update(
                "state_update",
                json!({"state":"idle","stopReason":"end_turn"}),
            ),
            Step::UntilInputCloses,
        ],
    );
    let mut child = Ended(
        sandbox
            .command(&["acp"], &[("PATH", &path)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut input = child.0.stdin.take().unwrap();
    let output = child.0.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut send = |id: u64, method: &str, params| {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
    };
    let next = || -> Value {
        serde_json::from_str(&rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap()).unwrap()
    };
    send(
        1,
        "initialize",
        json!({"protocolVersion":1,"clientCapabilities":{}}),
    );
    assert_eq!(next()["result"]["protocolVersion"], 1);
    send(
        2,
        "session/new",
        json!({"cwd":sandbox.work(),"mcpServers":[]}),
    );
    let opened = next();
    let session = opened["result"]["sessionId"].as_str().unwrap();
    send(
        3,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":"go"}]}),
    );
    let mut key = None;
    let mut withdrawn = false;
    let mut reply = String::new();
    loop {
        let msg = next();
        match msg["method"].as_str() {
            Some("session/request_permission") => {
                key = Some(msg["id"].clone());
            }
            Some("$/cancel_request") => {
                assert_eq!(Some(&msg["params"]["requestId"]), key.as_ref());
                withdrawn = true;
            }
            Some("session/update") => {
                if let Some(text) = msg["params"]["update"]["content"]["text"].as_str() {
                    reply.push_str(text);
                }
            }
            _ => {
                assert_eq!(msg["id"], 3);
                assert_eq!(msg["result"]["stopReason"], "end_turn");
                break;
            }
        }
    }
    assert!(withdrawn);
    assert_eq!(
        reply,
        "[Fixture]\n\noriginal\n(the agent revised its answer)\ncorrected"
    );
    drop(input);
    assert!(child.0.wait().unwrap().success());
}
