//! The protocol's versions: the second, the fall-back to the first, and what the chat does not know.

use super::*;

// An agent on another version of the protocol is refused before a session.
#[test]
fn another_version_of_the_protocol_is_refused() {
    let steps = vec![
        expect(r#""protocolVersion":2"#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": 3 } })),
        Step::UntilInputCloses,
    ];
    let (held, _) = chat(steps, vec![], vec![]);
    assert_eq!(
        held.unwrap_err().to_string(),
        "the agent refused initialize: Invalid request: unsupported ACP protocol version 3; this \
         endpoint only supports ACP protocol version 2"
    );
}

/// The answers to `initialize` and `session/new` of an agent that selects
/// the protocol's second version, its session started with `options`.
fn opening_second(options: &serde_json::Value) -> Vec<Step> {
    vec![
        expect_all(&[r#""method":"initialize""#, r#""protocolVersion":2"#]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": {
            "protocolVersion": 2,
            "info": { "name": "fake", "title": "Fake", "version": "2.0" },
            "capabilities": { "session": {} },
        }})),
        expect_all(&[r#""method":"session/new""#, r#""cwd":"/"#]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 2,
            "result": { "sessionId": "s1", "configOptions": options } })),
    ]
}

/// A piece of the agent's answer, as the second version sends it.
fn chunk_second(text: &str) -> Step {
    chunk_for("a1", text)
}

fn chunk_for(id: &str, text: &str) -> Step {
    update(
        "agent_message_chunk",
        json!({ "messageId": id, "content": { "type": "text", "text": text } }),
    )
}

/// A worker error carrying a credential cannot reach the screen or a later handover.
#[test]
fn the_second_version_withholds_a_credential_in_a_turn_error() {
    let marker = "tmc_local_test_marker";
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        taken(3),
        state("running", json!({})),
        state(
            "idle",
            json!({
                "stopReason": "error",
                "error": {"code": -32603, "message": format!("refused {marker}")}
            }),
        ),
        Step::UntilInputCloses,
    ]);
    let (result, shown, _, record) = chat_among(
        steps,
        Among {
            seconds: vec![],
            others: &Vec::new,
            recorded: true,
        },
        vec![line("go"), Event::InputClosed],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    result.unwrap();
    for output in [shown, record] {
        assert!(output.contains("possible credential"));
        assert!(!output.contains(marker));
    }
}

// A whole chat in the protocol's second version: a prompt's answer does not
// end the turn, the agent's idle state does; a command's output comes from
// its terminal, and a file's change from its patch.
#[test]
fn a_chat_in_the_second_version_draws_text_commands_and_changes() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("first"),
        // Idle before it has worked is no end of the turn.
        state("idle", json!({})),
        state("running", json!({})),
        taken(3),
        chunk_second("Hel"),
        chunk_second("lo"),
        update("terminal_update", json!({ "terminalId": "x1" })),
        update(
            "tool_call_update",
            json!({ "toolCallId": "t1", "kind": "execute", "title": "Terminal",
            "status": "pending", "rawInput": {},
            "content": [{ "type": "terminal", "terminalId": "x1" }] }),
        ),
        update(
            "tool_call_update",
            json!({ "toolCallId": "t1", "title": "ls", "rawInput": { "command": "ls" } }),
        ),
        // "a.txt\n", then "b.txt" after it.
        update(
            "terminal_update",
            json!({ "terminalId": "x1", "output": { "data": "YS50eHQK" } }),
        ),
        update(
            "terminal_output_chunk",
            json!({ "terminalId": "x1", "data": "Yi50eHQ=" }),
        ),
        update(
            "tool_call_update",
            json!({ "toolCallId": "t1", "status": "completed" }),
        ),
        update(
            "tool_call_update",
            json!({ "toolCallId": "t2", "kind": "edit", "title": "Edit a.txt",
            "status": "completed", "content": [{ "type": "diff",
                "changes": [{ "operation": "modify", "path": "/w/a.txt" }],
                "patch": { "format": "git_patch", "text":
                    "diff --git /w/a.txt /w/a.txt\n--- /w/a.txt\n+++ /w/a.txt\n\
                     @@ -1,2 +1,2 @@\n-old\n+new\n same\n" } }] }),
        ),
        update(
            "tool_call_update",
            json!({ "toolCallId": "t3", "kind": "execute", "title": "make",
            "status": "cancelled", "rawInput": { "command": "make" } }),
        ),
        chunk_second("Done."),
        state(
            "idle",
            json!({ "stopReason": "end_turn",
            "usage": { "totalTokens": 12, "inputTokens": 7, "outputTokens": 5 } }),
        ),
        // An agent need not say it is running: its answer is work enough.
        prompt("second"),
        taken(4),
        chunk_for("a2", "Two\n"),
        state("idle", json!({ "stopReason": "end_turn" })),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("first")],
        vec![("Hel", vec![line("second"), Event::InputClosed])],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 2.0\nHello\n$ ls\n  a.txt\n  b.txt\n· Edit a.txt\n± /w/a.txt\n  - old\n  + new\n\
         $ make\n  (failed)\nDone.\nTwo\n"
    );
}

// In the second version a permission request is about what its title says,
// and its answer goes back under its id.
#[test]
fn a_permission_request_in_the_second_version_waits_for_an_answer() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        taken(3),
        state("running", json!({})),
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": "p1", "method": "session/request_permission",
            "params": { "sessionId": "s1", "title": "Write notes.txt", "options": [
                { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                { "optionId": "always", "name": "Always allow", "kind": "allow_always" },
                { "optionId": "reject", "name": "Reject", "kind": "reject_once" },
            ] } }),
        ),
        answered("p1", "selected", Some("always")),
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": "p2", "method": "session/request_permission",
            "params": { "sessionId": "s1", "title": "Run it",
                "subject": { "type": "command", "command": "make test", "cwd": "/w" },
                "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }] } }),
        ),
        answered("p2", "selected", Some("allow")),
        chunk_second("written"),
        state("idle", json!({ "stopReason": "end_turn" })),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("3) Reject\n", vec![line("2")]),
            (
                "? Run it · in /w · $ make test\n  1) Allow\n",
                vec![line("1")],
            ),
            ("written", vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 2.0\n? Write notes.txt\n  1) Allow   2) Always allow   3) Reject\n\
         ? Run it · in /w · $ make test\n  1) Allow\nwritten\n"
    );
}

/// A command can ask twice in its turn; detached work cannot ask again in the next turn.
#[test]
fn command_permission_ids_belong_to_the_turn_that_first_used_them() {
    let ask = |id, title, tool| {
        Step::Send(
            json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission",
            "params":{"sessionId":"s1","title":title,
                "subject":{"type":"command","toolCallId":tool,"command":"make","cwd":"/w"},
                "options":[{"optionId":"yes","name":"Yes","kind":"allow_once"}]}}),
        )
    };
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("first"),
        taken(3),
        state("running", json!({})),
        ask("a", "Build", "build"),
        answered("a", "selected", Some("yes")),
        ask("b", "Build again", "build"),
        answered("b", "selected", Some("yes")),
        chunk_second("first done\n"),
        state("idle", json!({})),
        ask("idle", "Background check", "background"),
        answered("idle", "cancelled", None),
        chunk_for("between", "ready for second\n"),
        prompt("second"),
        taken(4),
        state("running", json!({})),
        ask("late", "Detached build", "build"),
        ask("retry", "Background check again", "background"),
        chunk_for("second-answer", "second done\n"),
        state("idle", json!({})),
        answered("late", "cancelled", None),
        answered("retry", "cancelled", None),
        Step::UntilInputCloses,
    ]);
    let (result, shown) = chat(
        steps,
        vec![line("first")],
        vec![
            ("? Build · in /w · $ make\n  1) Yes\n", vec![line("1")]),
            (
                "? Build again · in /w · $ make\n  1) Yes\n",
                vec![line("1")],
            ),
            ("ready for second", vec![line("second")]),
            ("second done", vec![Event::InputClosed]),
        ],
    );
    result.unwrap();
    assert!(shown.contains("second done"), "{shown}");
    assert!(!shown.contains("Detached build"), "{shown}");
    assert!(!shown.contains("Background check"), "{shown}");
}

/// The second version's latest open takes the turns and asks; the session it replaced is refused.
#[test]
fn a_replacement_v2_session_owns_its_tools_and_latest_open_reply() {
    let ask = |session, wire| {
        Step::Send(json!({"jsonrpc":"2.0","id":wire,
        "method":"session/request_permission","params":{"sessionId":session,"title":"Build",
        "subject":{"type":"command","toolCallId":"build","command":"make","cwd":"/"},
        "options":[{"optionId":"yes","name":"Yes","kind":"allow_once"}]}}))
    };
    let state = |session, state| {
        Step::Send(json!({"jsonrpc":"2.0","method":"session/update",
        "params":{"sessionId":session,"update":{"sessionUpdate":"state_update","state":state}}}))
    };
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("first"),
        taken(3),
        state("s1", "running"),
        ask("s1", "first"),
        answered("first", "selected", Some("yes")),
        state("s1", "idle"),
        expect(r#""method":"session/new""#),
        Step::Send(json!({"jsonrpc":"2.0","method":"auth/status_update","params":{"state":"authenticated"}})),
        expect(r#""method":"session/new""#),
        Step::Send(json!({"jsonrpc":"2.0","id":5,"result":{"sessionId":"latest"}})),
        Step::Send(json!({"jsonrpc":"2.0","id":4,"result":{"sessionId":"earlier"}})),
        expect_all(&[r#""method":"session/prompt""#, r#""sessionId":"latest""#]),
        taken(6),
        state("latest", "running"),
        ask("latest", "second"),
        answered("second", "selected", Some("yes")),
        state("latest", "idle"),
        Step::UntilInputCloses,
    ]);
    let dir = scratch();
    let (mut agent, events) = stand_in(&dir, &steps);
    let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
    let opened = |id, session| {
        assert!(
            matches!(next(), Incoming::Response { id: who, result: Ok(acp::Answer::Opened(reply)) }
            if id == who && reply.session_id.0.as_ref() == session)
        );
    };
    let refused =
        |id| assert!(matches!(next(), Incoming::Response { id: who, result: Err(_) } if who == id));
    let ended = |id| {
        assert!(
            matches!(next(), Incoming::Response { id: who, result: Ok(acp::Answer::Turn(_)) } if who == id)
        );
    };
    let ticket = || match next() {
        Incoming::Permission { id, .. } => id,
        other => panic!("expected permission, got {other:?}"),
    };
    let new = || acp::new_session(std::path::Path::new("/"));
    agent.request(acp::initialize()).unwrap();
    assert!(matches!(
        next(),
        Incoming::Response {
            result: Ok(acp::Answer::Started(_)),
            ..
        }
    ));
    opened(agent.request(new()).unwrap(), "s1");
    let first = agent.request(acp::prompt("s1", ["first"])).unwrap();
    assert_eq!(next(), Incoming::Inserted(first));
    let first_ticket = ticket();
    refused(agent.request(new()).unwrap());
    agent.respond(&first_ticket, acp::selected("yes")).unwrap();
    ended(first);

    let earlier = agent.request(new()).unwrap();
    assert!(matches!(next(), Incoming::SignIn(_)));
    refused(agent.request(acp::prompt("s1", ["replaced"])).unwrap());
    let latest = agent.request(new()).unwrap();
    opened(latest, "latest");
    opened(earlier, "earlier");
    let second = agent.request(acp::prompt("latest", ["second"])).unwrap();
    assert_eq!(next(), Incoming::Inserted(second));
    let second_ticket = ticket();
    assert_ne!(first_ticket, second_ticket);
    agent.respond(&second_ticket, acp::selected("yes")).unwrap();
    ended(second);
    agent.stop();
    std::fs::remove_dir_all(dir).unwrap();
}

/// Both worker processes start on their own default until asked for the other model.
fn opening_on_second_model() -> Vec<Step> {
    let offering = |current: &str| {
        json!([{ "configId": "model", "name": "Model", "category": "model", "type": "select",
            "currentValue": current, "options": [
                { "value": "alpha", "name": "Alpha" }, { "value": "beta", "name": "Beta 2" }] },
            { "configId": "fast", "name": "Fast", "type": "boolean", "currentValue": false }])
    };
    let mut steps = opening_second(&offering("alpha"));
    steps.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""sessionId":"s1""#,
            r#""configId":"model""#,
            r#""type":"id""#,
            r#""value":"beta""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("beta") } })),
    ]);
    steps
}

// In the second version a model is one of the session's options, named by
// `configId`, and is set by its value's id.
#[test]
fn a_model_is_picked_in_the_second_version() {
    let mut steps = opening_on_second_model();
    steps.extend([
        prompt("go"),
        taken(4),
        state("running", json!({})),
        chunk_second("from beta"),
        state("idle", json!({ "stopReason": "end_turn" })),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/model 2"),
            line("go"),
            line("/model"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 2.0\n(model: Beta 2)\nfrom beta\n\
         Fake\n  1) Alpha  (alpha)\n* 2) Beta 2  (beta)\n\
         /model <number> changes the model.\n"
    );
}

// In the second version an interrupt is `session/cancel` too, and the turn
// has stopped when the agent is idle for that reason; a turn that failed
// says why.
#[test]
fn an_interrupt_and_a_failed_turn_in_the_second_version() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        taken(3),
        state("running", json!({})),
        chunk_second("working"),
        expect_all(&[r#""method":"session/cancel""#, r#""sessionId":"s1""#]),
        state("idle", json!({ "stopReason": "cancelled" })),
        prompt("again"),
        taken(4),
        state("running", json!({})),
        state(
            "idle",
            json!({ "stopReason": "error",
            "error": { "code": -32603, "message": "the model is away" } }),
        ),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("working", vec![Event::Interrupt]),
            ("(stopped)\n", vec![line("again"), Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 2.0\nworking\n(stopping this turn; interrupt again to end the chat)\n(stopped)\n\
         (the agent could not answer: the model is away)\n"
    );
}

// What the chat does not know is skipped or refused, and never drawn: the
// account an agent is signed in to, a request for a file, a line that is no
// message, an update of a kind it has no drawing for.
#[test]
fn what_the_chat_does_not_know_is_refused_or_skipped() {
    let steps = vec![
        expect_all(&[r#""protocolVersion":2"#, r#""capabilities":{}"#]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": 1 } })),
        expect_all(&[
            r#""method":"session/new""#,
            r#""cwd":"/"#,
            r#""mcpServers":[]"#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "method": "auth/status_update",
            "params": { "state": "authenticated", "accounts": [{ "email": "person@example.com" }] } })),
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": 9, "method": "fs/read_text_file", "params": {} }),
        ),
        expect_all(&[r#""code":-32601"#, r#""id":9"#]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "s1" } })),
        prompt("go"),
        Step::Send(json!({ "jsonrpc": "2.0", "method": "_auth/status_update",
            "params": { "authStatus": { "account": { "email": "person@example.com" } } } })),
        Step::Raw("not a message"),
        update("usage_update", json!({ "used": 5, "size": 10 })),
        update(
            "agent_thought_chunk",
            json!({ "content": { "type": "text", "text": "hm" } }),
        ),
        chunk("fine"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ];
    let (held, drawn) = chat(steps, vec![line("go"), Event::InputClosed], vec![]);
    held.unwrap();
    assert_eq!(drawn, "Agent\nfine\n");
}

// Streamed and full messages agree in the record, including a correction to an earlier message.
#[test]
fn the_second_version_records_the_authoritative_answer() {
    let full = |id, text| {
        update(
            "agent_message",
            json!({
                "messageId": id, "content": [{"type": "text", "text": text}]
            }),
        )
    };
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        state("running", json!({})),
        chunk_second("Fi"),
        full("a1", "First"),
        full("a1", "First"),
        full("a2", " and second"),
        full("a1", "Revised"),
        update("agent_message", json!({"messageId":"a1", "_meta":{}})),
        state("idle", json!({"stopReason":"end_turn"})),
        taken(3),
        Step::UntilInputCloses,
    ]);
    let (result, shown, _, record) = chat_among(
        steps,
        Among {
            seconds: vec![],
            others: &Vec::new,
            recorded: true,
        },
        vec![line("go"), Event::InputClosed],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    result.unwrap();
    assert_eq!(
        shown,
        "Fake 2.0\nFirst and second\n(the agent revised its answer)\nRevised and second\n"
    );
    assert!(record.contains("Revised and second"), "{record}");
    assert!(!record.contains("First and second"), "{record}");
}

/// A correction keeps the breaks introduced by a permission's tool and late terminal output.
#[test]
fn second_version_revisions_keep_tool_breaks() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        taken(3),
        update(
            "tool_call_update",
            json!({"toolCallId":"build","title":"Build","status":"completed",
                "content":[{"type":"terminal","terminalId":"x"}]}),
        ),
        chunk_second("first"),
        Step::Send(
            json!({"jsonrpc":"2.0","id":"p","method":"session/request_permission",
                "params":{"sessionId":"s1","title":"Check",
                    "subject":{"type":"tool_call","toolCall":{"toolCallId":"check","title":"Check"}},
                    "options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]}}),
        ),
        answered("p", "cancelled", None),
        chunk_for("a2", "second"),
        update(
            "terminal_output_chunk",
            json!({"terminalId":"x","data":"QQ=="}),
        ),
        chunk_for("a3", "third"),
        update(
            "agent_message",
            json!({"messageId":"a1","content":[{"type":"text","text":"corrected"}]}),
        ),
        state("idle", json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let (result, shown, _, record) = chat_among(
        steps,
        Among {
            seconds: vec![],
            others: &Vec::new,
            recorded: true,
        },
        vec![line("go"), Event::InputClosed],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    result.unwrap();
    let expected = "corrected\nsecond\nthird";
    assert!(shown.ends_with(&format!("{expected}\n")), "{shown}");
    let rows = lines_of_record(&record);
    let answer = rows.iter().find(|row| row["by"] == "fake").unwrap();
    assert_eq!(answer["text"], expected);
}

// A repeated idle after insertion or a foreign session's output cannot conclude this turn.
#[test]
fn the_second_version_scopes_updates_to_the_active_session_and_foreground() {
    let foreign = |kind: &str, mut fields: serde_json::Value| {
        fields["sessionUpdate"] = json!(kind);
        Step::Send(json!({"jsonrpc":"2.0","method":"session/update","params":{
            "sessionId":"elsewhere", "update":fields}}))
    };
    let mut steps = opening_second(&json!([]));
    let opened = steps.pop().unwrap();
    steps.push(update(
        "terminal_update",
        json!({"terminalId":"old","output":{"data":"c3RhbGU="}}),
    ));
    steps.push(opened);
    steps.extend([
        prompt("go"),
        taken(3),
        state("idle", json!({"stopReason":"max_tokens"})),
        foreign("agent_message_chunk", json!({"messageId":"wrong","content":{"type":"text","text":"foreign"}})),
        foreign("state_update", json!({"state":"running"})),
        foreign("state_update", json!({"state":"idle","stopReason":"cancelled"})),
        Step::Send(json!({"jsonrpc":"2.0","id":"elsewhere","method":"session/request_permission",
            "params":{"sessionId":"elsewhere","title":"foreign permission","options":[{"optionId":"yes","kind":"allow_once","name":"Yes"}]}})),
        answered("elsewhere","cancelled",None),
        state("running", json!({})),
        update("tool_call_update",json!({"toolCallId":"tool","title":"Output","status":"completed","content":[{"type":"terminal","terminalId":"old"}]})),
        chunk_second("actual"),
        state("idle", json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let (result, shown) = chat(steps, vec![line("go"), Event::InputClosed], vec![]);
    result.unwrap();
    assert_eq!(shown, "Fake 2.0\n· Output\nactual\n");
}

// An agent can withdraw a request without user input and ask another question on the same turn.
#[test]
fn a_withdrawn_second_version_permission_is_declined_and_removed() {
    let ask = |id, title| {
        Step::Send(
            json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission",
        "params":{"sessionId":"s1","title":title,"options":[{"optionId":"yes","kind":"allow_once","name":"Yes"}]}}),
        )
    };
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        taken(3),
        state("running", json!({})),
        ask("old", "Old request"),
        Step::Send(
            json!({"jsonrpc":"2.0","method":"$/cancel_request","params":{"requestId":"old"}}),
        ),
        answered("old", "cancelled", None),
        ask("new", "New request"),
        answered("new", "selected", Some("yes")),
        chunk_second("done"),
        state("idle", json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let (result, shown) = chat(
        steps,
        vec![line("go")],
        vec![
            ("? New request\n  1) Yes\n", vec![line("1")]),
            ("done", vec![Event::InputClosed]),
        ],
    );
    result.unwrap();
    assert!(shown.contains("New request"));
    assert!(shown.ends_with("done\n"));
}

// Cancelling before insertion can reject the prompt without any subsequent idle.
#[test]
fn a_second_version_prompt_cancelled_before_insertion_stops() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        state("running", json!({})),
        chunk_second("working"),
        expect(r#""method":"session/cancel""#),
        Step::Send(
            json!({"jsonrpc":"2.0","id":3,"error":{"code":-32800,"message":"request cancelled"}}),
        ),
        Step::UntilInputCloses,
    ]);
    let (result, shown) = chat(
        steps,
        vec![line("go")],
        vec![
            ("working", vec![Event::Interrupt]),
            ("(stopped)", vec![Event::InputClosed]),
        ],
    );
    result.unwrap();
    assert!(shown.ends_with("(stopped)\n"));
}

// A turn given up at its deadline leaves the chat open for the next, and
// closing stdin cannot turn it into a successful exit.
#[test]
fn a_piped_second_version_chat_goes_on_after_a_deadline_and_reports_it() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        taken(3),
        state("running", json!({})),
        chunk_second("waiting\n"),
        Step::UntilInputCloses,
    ]);
    let (result, shown) = chat(
        steps,
        vec![line("go")],
        vec![
            (
                "waiting",
                vec![Event::Agent(0, Incoming::Expired(3)), line("/help")],
            ),
            ("Chat commands", vec![Event::InputClosed]),
        ],
    );
    assert!(result.unwrap_err().to_string().contains("deadline"));
    let failed = shown.find("the agent did not finish its turn").unwrap();
    assert!(shown.find("Chat commands").unwrap() > failed, "{shown}");
}

/// A replacement can reuse the wire IDs while a completion from the expired worker is queued.
#[test]
fn a_second_version_timeout_isolates_the_next_prompt_to_the_same_agent() {
    use acp::protocol as p;

    let mut first = opening_on_second_model();
    first.extend([
        prompt("first task"),
        taken(4),
        state("running", json!({})),
        chunk_second("partial answer\n"),
        shell("if IFS= read -r line; then exit 1; fi; : > first-stopped"),
    ]);
    let mut replacement = opening_on_second_model();
    replacement.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            r#""sessionId":"s1""#,
            "first task",
            "partial answer",
            r#""text":"next task""#,
        ]),
        shell("test -f first-stopped || exit 1"),
        taken(4),
        state("running", json!({})),
        Step::Send(
            json!({"jsonrpc":"2.0","id":"p","method":"session/request_permission",
            "params":{"sessionId":"s1","title":"Proceed",
            "options":[{"optionId":"yes","kind":"allow_once","name":"Allow"}]}}),
        ),
        answered("p", "selected", Some("yes")),
        chunk_second("replacement finished"),
        state("idle", json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let old_permission = Incoming::Permission {
        id: json!("p"),
        request: Box::new(p::RequestPermissionRequest::new(
            "s1",
            p::ToolCallUpdate::new(
                "old",
                p::ToolCallUpdateFields::new().title("obsolete request"),
            ),
            vec![p::PermissionOption::new(
                "yes",
                "Allow",
                p::PermissionOptionKind::AllowOnce,
            )],
        )),
    };
    let old_idle = Incoming::Response {
        id: 4,
        result: Ok(acp::Answer::Turn(p::PromptResponse::new(
            p::StopReason::MaxTokens,
        ))),
    };
    let (result, shown, _, record) = chat_among(
        first,
        Among {
            seconds: vec![("fake", "Fake", replacement)],
            others: &Vec::new,
            recorded: true,
        },
        vec![line("/model 2"), line("first task")],
        vec![
            (
                "partial answer",
                vec![Event::Agent(0, Incoming::Expired(4)), line("next task")],
            ),
            ("(starting Fake)", vec![Event::Agent(0, old_permission)]),
            ("? Send it to Fake?", vec![line("yes")]),
            (
                "1) Allow",
                vec![Event::Agent(0, old_idle), line("1"), Event::InputClosed],
            ),
        ],
        None,
        (Duration::ZERO, false),
    );
    assert!(
        result.unwrap_err().to_string().contains("deadline"),
        "{shown}"
    );
    let rows = lines_of_record(&record);
    assert!(!shown.contains("obsolete request"), "{shown}");
    assert_eq!(rows.iter().filter(|row| row["session"] == "s1").count(), 2);
    let answers: Vec<_> = rows.iter().filter(|row| row["by"] == "fake").collect();
    assert_eq!(answers.len(), 2, "{record}");
    assert!(
        answers.iter().all(|row| row["signed"] == "Fake · Beta 2"),
        "{record}"
    );
    assert_eq!(answers[0]["text"], "partial answer\n");
    assert_eq!(answers[1]["text"], "replacement finished");
    assert_eq!(answers[1]["stopped"], "end_turn");
}

// Renewed foreground work replaces an early idle observed before insertion.
#[test]
fn the_second_version_uses_the_latest_foreground_transition_at_insertion() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        state("running", json!({})),
        state("idle", json!({"stopReason":"cancelled"})),
        state("running", json!({})),
        taken(3),
        chunk_second("ready"),
        state("idle", json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let (result, shown) = chat(steps, vec![line("go"), Event::InputClosed], vec![]);
    result.unwrap();
    assert_eq!(shown, "Fake 2.0\nready\n");
}

/// A completed tool's late terminal output appends once; a new snapshot replaces it and null clears it.
#[test]
fn late_terminal_output_in_the_second_version_updates_the_completed_tool() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        taken(3),
        state("running", json!({})),
        update(
            "terminal_update",
            json!({"terminalId":"x","output":{"data":"QQ=="}}),
        ),
        update(
            "tool_call_update",
            json!({"toolCallId":"t","title":"Build","status":"completed",
            "content":[{"type":"terminal","terminalId":"x"}]}),
        ),
        update(
            "terminal_output_chunk",
            json!({"terminalId":"x","data":"Qg=="}),
        ),
        update(
            "terminal_update",
            json!({"terminalId":"x","output":{"data":"Qw=="}}),
        ),
        update("terminal_update", json!({"terminalId":"x","output":null})),
        chunk_second("done"),
        state("idle", json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![("done", vec![Event::InputClosed])],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 2.0\n· Build\n  A\n  B\n  (terminal output replaced)\n  C\n  (terminal output cleared)\ndone\n"
    );
}

// A turn of tool calls alone ends on idle, with no state before it.
#[test]
fn a_second_version_turn_of_tool_calls_alone_ends_on_idle() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        taken(3),
        update(
            "tool_call_update",
            json!({"toolCallId":"t","title":"Look","status":"completed"}),
        ),
        state("idle", json!({"stopReason":"end_turn"})),
        prompt("again"),
        taken(4),
        chunk_second("second"),
        state("idle", json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go"), line("again"), Event::InputClosed],
        vec![],
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 2.0\n· Look\nsecond\n");
}

/// Only a nonempty thought establishes work, and its content stays off the screen.
#[test]
fn a_second_version_full_thought_alone_ends_on_idle() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        taken(3),
        update("agent_thought", json!({"messageId":"t","_meta":{"a":1}})),
        update("agent_thought", json!({"messageId":"t","content":[]})),
        state("idle", json!({"stopReason":"cancelled"})),
        update(
            "agent_thought",
            json!({"messageId":"t","content":[{"type":"text","text":"private thought"}]}),
        ),
        state("idle", json!({"stopReason":"end_turn"})),
        // A missed idle ends visibly here instead of waiting for the inactivity timeout.
        chunk_for("late", "ready\n"),
        state("idle", json!({"stopReason":"max_tokens"})),
        prompt("again"),
        taken(4),
        chunk_second("second"),
        state("idle", json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![("ready\n", vec![line("again"), Event::InputClosed])],
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 2.0\nready\nsecond\n");
}

/// A foreground permission can be the only work before idle.
#[test]
fn a_second_version_permission_alone_ends_on_idle() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        taken(3),
        Step::Send(
            json!({"jsonrpc":"2.0","id":"p","method":"session/request_permission",
            "params":{"sessionId":"s1","title":"Build",
                "subject":{"type":"command","command":"make","cwd":"/w"},
                "options":[{"optionId":"yes","name":"Allow","kind":"allow_once"}]}}),
        ),
        answered("p", "selected", Some("yes")),
        state("idle", json!({"stopReason":"end_turn"})),
        chunk_for("late", "ready\n"),
        state("idle", json!({"stopReason":"max_tokens"})),
        prompt("again"),
        taken(4),
        chunk_second("second"),
        state("idle", json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("1) Allow\n", vec![line("y")]),
            ("ready\n", vec![line("again"), Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 2.0\n? Build · in /w · $ make\n  1) Allow\nready\nsecond\n"
    );
}

/// Delivery evidence survives a timed-out handover and the previous writer can work again.
#[test]
fn a_second_version_handover_remembers_delivery_at_expiry() {
    for (accepted, late, evidence) in [
        (false, false, "delivery unknown"),
        (true, false, "accepted the prompt"),
        (false, true, "accepted the prompt"),
    ] {
        let mut first = opening();
        first.extend([
            expect(r#""text":"carry on""#),
            shell("test -f recipient-stopped || exit 2"),
            chunk("still here"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let mut second = opening_second(&json!([]));
        second.push(prompt("try it"));
        if accepted {
            second.push(taken(3));
        }
        second.extend([
            state("running", json!({})),
            chunk_second("waiting\n"),
            shell("cat >/dev/null; : > recipient-stopped"),
        ]);
        let mut after_expiry = vec![Event::Agent(1, Incoming::Expired(3))];
        if late {
            after_expiry.push(Event::Agent(1, Incoming::Inserted(3)));
        }
        after_expiry.extend([line("/handoff"), line("carry on"), Event::InputClosed]);
        let (result, shown, _, record) = chat_among(
            first,
            Among {
                seconds: vec![("other-acp", "Other", second)],
                others: &Vec::new,
                recorded: true,
            },
            vec![line("/other try it")],
            vec![("waiting", after_expiry)],
            None,
            (Duration::ZERO, false),
        );
        assert!(
            result.unwrap_err().to_string().contains("deadline"),
            "{shown}"
        );
        assert!(
            shown.contains(evidence) && shown.contains("still here"),
            "{shown}"
        );
        assert!(!record.contains(r#""stage":"rejected""#), "{record}");
        assert_eq!(
            record.contains(r#""stage":"inserted""#),
            accepted || late,
            "{record}"
        );
    }
}

/// A failed handover records whether the receiving agent actually inserted its prompt.
#[test]
fn a_second_version_handover_distinguishes_rejection_from_a_failed_inserted_turn() {
    for inserted in [false, true] {
        let mut first = opening();
        first.extend([
            expect(r#""text":"carry on""#),
            chunk("still here"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let mut second = opening_second(&json!([]));
        second.push(prompt("try it"));
        if inserted {
            second.extend([
                taken(3),
                state("running", json!({})),
                state(
                    "idle",
                    json!({
                        "stopReason": "error",
                        "error": {"code": -32603, "message": "failed after delivery"}
                    }),
                ),
            ]);
        } else {
            second.push(Step::Send(
                json!({"jsonrpc":"2.0","id":3,"error":{"code":-32800,"message":"cancelled"}}),
            ));
        }
        second.push(Step::UntilInputCloses);
        let (result, shown, _, record) = chat_among(
            first,
            Among {
                seconds: vec![("other-acp", "Other", second)],
                others: &Vec::new,
                recorded: true,
            },
            vec![
                line("/other try it"),
                line("/handoff"),
                line("carry on"),
                Event::InputClosed,
            ],
            vec![],
            None,
            (Duration::ZERO, false),
        );
        result.unwrap();
        let evidence = if inserted {
            "accepted the prompt"
        } else {
            "returned an error"
        };
        assert!(
            shown.contains(evidence) && shown.contains("still here"),
            "{shown}"
        );
        assert_eq!(
            record.contains(r#""stage":"inserted""#),
            inserted,
            "{record}"
        );
        assert_ne!(
            record.contains(r#""stage":"rejected""#),
            inserted,
            "{record}"
        );
    }
}

/// A terminal belongs to its first turn even if it kept no output.
#[test]
fn second_version_terminals_without_output_retire_with_their_turn() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("one"),
        taken(3),
        update(
            "tool_call_update",
            json!({"toolCallId":"first","title":"Setup","status":"completed",
                "content":[{"type":"terminal","terminalId":"referenced"}]}),
        ),
        update("terminal_update", json!({"terminalId":"silent"})),
        update(
            "terminal_update",
            json!({"terminalId":"cleared","output":{"data":"QQ=="}}),
        ),
        update(
            "terminal_update",
            json!({"terminalId":"cleared","output":null}),
        ),
        chunk_second("one\n"),
        state("idle", json!({})),
        prompt("two"),
        taken(4),
        update(
            "terminal_output_chunk",
            json!({"terminalId":"silent","data":"Qg=="}),
        ),
        update(
            "terminal_update",
            json!({"terminalId":"cleared","output":{"data":"Qw=="}}),
        ),
        update(
            "terminal_output_chunk",
            json!({"terminalId":"referenced","data":"RA=="}),
        ),
        update(
            "tool_call_update",
            json!({"toolCallId":"tool","title":"Output","status":"completed","content":[
                {"type":"terminal","terminalId":"silent"},{"type":"terminal","terminalId":"cleared"},
                {"type":"terminal","terminalId":"referenced"}
            ]}),
        ),
        chunk_for("a2", "two"),
        state("idle", json!({})),
        Step::UntilInputCloses,
    ]);
    let (result, shown) = chat(
        steps,
        vec![line("one"), line("two"), Event::InputClosed],
        vec![],
    );
    result.unwrap();
    assert_eq!(shown, "Fake 2.0\n· Setup\none\n· Output\ntwo\n");
}

/// A detached tool cannot supply the next turn's activity or ask for permission on its behalf.
#[test]
fn detached_second_version_tools_do_not_end_the_next_turn() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("one"),
        taken(3),
        state("running", json!({})),
        chunk_second("one\n"),
        update("agent_thought_chunk", json!({"messageId":"shared","content":{"type":"text","text":"old thought"}})),
        update("tool_call_update", json!({"toolCallId":"watch","title":"Watch","status":"in_progress"})),
        state("idle", json!({"background":[{"type":"tool_call","toolCallId":"watch"}]})),
        prompt("two"),
        taken(4),
        chunk_second("late chunk"),
        update("agent_message", json!({"messageId":"a1","content":[{"type":"text","text":"late revision"}]})),
        update("agent_thought_chunk", json!({"messageId":"shared","content":{"type":"text","text":"late thought"}})),
        update("tool_call_update", json!({"toolCallId":"watch","title":"detached","status":"completed"})),
        Step::Send(json!({"jsonrpc":"2.0","id":"old","method":"session/request_permission",
            "params":{"sessionId":"s1","title":"old request","subject":{"type":"tool_call","toolCall":{"toolCallId":"watch"}},
            "options":[{"optionId":"yes","kind":"allow_once","name":"Allow"}]}})),
        answered("old","cancelled",None),
        state("idle", json!({"stopReason":"max_tokens","background":[]})),
        update("tool_call_update", json!({"toolCallId":"fresh","title":"foreground","status":"completed"})),
        chunk_for("shared","two"),
        state("idle",json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let (result, shown) = chat(
        steps,
        vec![line("one"), line("two"), Event::InputClosed],
        vec![],
    );
    result.unwrap();
    assert_eq!(shown, "Fake 2.0\none\n· Watch\n· foreground\ntwo\n");
}

// What the agent says after its turn is drawn, as a tool call then is.
#[test]
fn second_version_text_after_the_turn_is_drawn() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("go"),
        taken(3),
        state("running", json!({})),
        chunk_second("answer\n"),
        state("idle", json!({"stopReason":"end_turn"})),
        update(
            "agent_message_chunk",
            json!({ "messageId": "a2", "content": { "type": "text", "text": "late\n" } }),
        ),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![("late", vec![Event::InputClosed])],
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 2.0\nanswer\nlate\n");
}

/// The writer's board follows one v2 checklist through replacement and removal.
#[test]
fn the_second_version_updates_and_removes_the_writers_plan_on_the_board() {
    let plan = |write, test| {
        update(
            "plan_update",
            json!({"plan":{"type":"items","planId":"work","entries":[
                {"content":"read","priority":"high","status":"completed"},
                {"content":"write","priority":"medium","status":write},
                {"content":"test","priority":"low","status":test}
            ]}}),
        )
    };
    let mut writer = opening_second(&json!([]));
    writer.extend([
        prompt("go"),
        taken(3),
        state("running", json!({})),
        plan("in_progress", "pending"),
        plan("completed", "completed"),
        update("plan_removed", json!({"planId":"work"})),
        chunk_second("finished"),
        state("idle", json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let mut frames = Vec::new();
    let (held, _, _, _) = chat_running(
        &Checkout::plain(),
        writer,
        vec![line("/board"), line("go")],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: vec![then("finished", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: false,
            asked: None,
            board: Some((&mut frames, Vec::new())),
        },
    );
    held.unwrap();
    let mut shown = frames.iter().flatten().map(|frame| frame.join("\n"));
    assert!(shown.any(|frame| frame.contains("plan: 1 of 3 done, now: write")));
    assert!(shown.any(|frame| frame.contains("plan: 3 of 3 done")));
    assert!(
        shown.any(|frame| frame.contains("Writer · Fake · working") && !frame.contains("plan:"))
    );
}

// Usage that loses its size is no longer said to fill the context.
#[test]
fn second_version_usage_without_its_size_clears_the_context() {
    let mut steps = opening_second(&json!([]));
    steps.extend([
        prompt("one"),
        taken(3),
        state("running", json!({})),
        update(
            "usage_update",
            json!({ "used": 5, "size": 10,
            "_meta": { "_claude/rateLimit": { "rateLimitType":"daily" } } }),
        ),
        chunk_second("first\n"),
        state("idle", json!({"stopReason":"end_turn"})),
        prompt("two"),
        taken(4),
        state("running", json!({})),
        update("usage_update", json!({ "size": null, "_meta":null })),
        chunk_for("a2", "second\n"),
        state("idle", json!({"stopReason":"end_turn"})),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("one"),
            line("/usage"),
            line("two"),
            line("/usage"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    let (before, after) = drawn.split_once("second\n").unwrap();
    assert!(before.contains("context: 5 of 10 tokens"), "{drawn}");
    assert!(before.contains("daily limit"), "{drawn}");
    assert!(!after.contains("context"), "{drawn}");
    assert!(!after.contains("daily limit"), "{drawn}");
}
