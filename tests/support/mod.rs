//! A stand-in agent for the suites: a shell script that plays one side of
//! the protocol from a list of steps. The client numbers its requests from
//! 1, so a script answers `initialize` as 1, `session/new` as 2 and the
//! prompts from 3.

#![allow(dead_code, reason = "each suite uses its own part")]

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// One thing the stand-in does, in order.
pub(crate) enum Step {
    /// Reads a line and fails the script unless it holds each of these
    /// texts: a message's keys come in no promised order.
    Expect(Vec<String>),
    /// A line of the script's own.
    Shell(String),
    /// Writes a message.
    Send(Value),
    /// Writes a line as it is.
    Raw(&'static str),
    /// Starts a child that holds this FIFO open for writing until killed,
    /// and never ends by itself: a test that reads the FIFO's end can only
    /// pass because the child was ended.
    HoldOpen(PathBuf),
    /// Ends with this status.
    Exit(i32),
    /// Waits for its input to close, as an agent does, then ends.
    UntilInputCloses,
}

pub(crate) fn expect(text: &str) -> Step {
    Step::Expect(vec![text.to_owned()])
}

pub(crate) fn expect_all(texts: &[&str]) -> Step {
    Step::Expect(texts.iter().map(|text| (*text).to_owned()).collect())
}

pub(crate) fn shell(line: &str) -> Step {
    Step::Shell(line.to_owned())
}

/// The answers to `initialize` and `session/new`.
pub(crate) fn opening() -> Vec<Step> {
    opening_offering(Value::Null)
}

/// [`opening`], the session started with `options` as its options.
pub(crate) fn opening_offering(options: Value) -> Vec<Step> {
    opening_as("Fake", options)
}

/// [`opening_offering`] by an agent that calls itself `title`.
pub(crate) fn opening_as(title: &str, options: Value) -> Vec<Step> {
    vec![
        expect(r#""method":"initialize""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": {
            "protocolVersion": 1,
            "agentInfo": { "name": "fake", "title": title, "version": "1.0" },
        }})),
        expect(r#""method":"session/new""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 2,
            "result": { "sessionId": "s1", "configOptions": options } })),
    ]
}

/// A session's options: `models`, each an id and a name, with `current`
/// chosen, after an option that is no model.
pub(crate) fn offering(current: &str, models: &[(&str, &str)]) -> Value {
    let models: Vec<Value> = models
        .iter()
        .map(|(id, name)| json!({ "value": id, "name": name }))
        .collect();
    json!([
        { "id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
          "currentValue": "low", "options": [{ "value": "low", "name": "Low" }] },
        { "id": "model", "name": "Model", "category": "model", "type": "select",
          "currentValue": current, "options": models },
    ])
}

/// The answers of an agent asked what it can do, which says it answers
/// both questions: its sign-in is `state`, and a session would start with
/// `options` and two modes. ⚠ It names an account, which nothing may show.
pub(crate) fn asked(state: &str, options: Value) -> Vec<Step> {
    vec![
        expect(r#""method":"initialize""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": {
            "protocolVersion": 1,
            "agentInfo": { "name": "fake", "title": "Fake", "version": "1.0" },
            "agentCapabilities": { "auth": { "status": {} },
                "sessionCapabilities": { "options": {} } },
        }})),
        expect(r#""method":"auth/status""#),
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": 2, "result": { "state": state,
            "accounts": [{ "label": "Plan", "email": "person@example.com" }] } }),
        ),
        expect_all(&[r#""method":"session/options""#, r#""cwd":"/"#]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3, "result": {
            "configOptions": options,
            "modes": { "currentModeId": "ask", "availableModes": [
                { "id": "ask", "name": "Ask first" }, { "id": "auto", "name": "Auto" }] },
        }})),
        Step::UntilInputCloses,
    ]
}

/// A `session/update` of `kind` with `fields`.
pub(crate) fn update(kind: &str, fields: Value) -> Step {
    let mut update = json!({ "sessionUpdate": kind });
    if let (Some(update), Some(fields)) = (update.as_object_mut(), fields.as_object()) {
        update.extend(fields.clone());
    }
    Step::Send(json!({ "jsonrpc": "2.0", "method": "session/update",
        "params": { "sessionId": "s1", "update": update } }))
}

/// A piece of the agent's answer.
pub(crate) fn chunk(text: &str) -> Step {
    update(
        "agent_message_chunk",
        json!({ "content": { "type": "text", "text": text } }),
    )
}

/// The end of the turn request `id` began.
pub(crate) fn done(id: u64, stop_reason: &str) -> Step {
    Step::Send(json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": stop_reason } }))
}

/// A downstream agent with overlapping model and session IDs; its replies distinguish a reused session.
pub(crate) fn editor_agent(name: &str) -> Vec<Step> {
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

/// Writes the stand-in to `path` and makes it executable. Its commands are
/// named by path, since a suite's sandbox has no `PATH` to find them on.
pub(crate) fn plant_agent(path: &Path, steps: &[Step]) {
    use std::os::unix::fs::PermissionsExt;
    let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    // The client names its requests itself: `hear` keeps the id of each it
    // reads, which an answer to the request of that number is sent under.
    let mut script = String::from(
        r#"#!/bin/sh
asked=0
hear() {
  IFS= read -r line || return 1
  case "$line" in
    '{"jsonrpc":"2.0","id":"'*'","method":'*)
      rest=${line#'{"jsonrpc":"2.0","id":"'}
      asked=$((asked + 1))
      rest=${rest%%\"*}
      eval "id$asked=\$rest" ;;
  esac
}
expect() {
  hear || exit 7
  for text in "$@"; do
    case "$line" in
      *"$text"*) ;;
      *) echo "unexpected: $line" >&2; exit 9 ;;
    esac
  done
}
"#,
    );
    for step in steps {
        let line = match step {
            Step::Expect(texts) => {
                let texts: Vec<String> = texts.iter().map(|text| quoted(text)).collect();
                format!("expect {}", texts.join(" "))
            }
            Step::Shell(line) => line.replace("IFS= read -r line", "hear"),
            Step::Send(message) => sending(message),
            Step::Raw(line) => format!("printf '%s\\n' {}", quoted(line)),
            Step::HoldOpen(fifo) => format!(
                "(exec 3>{}; while :; do /bin/sleep 3600; done) &",
                quoted(&fifo.to_string_lossy())
            ),
            Step::Exit(status) => format!("exit {status}"),
            Step::UntilInputCloses => "/bin/cat >/dev/null".to_owned(),
        };
        script.push_str(&line);
        script.push('\n');
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The script's line that writes `message`.
pub(crate) fn sending(message: &Value) -> String {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
    match answered(message) {
        Some((before, number, after)) => format!(
            "printf '%s\"%s\"%s\\n' {} \"$id{number}\" {}",
            quoted(&before),
            quoted(&after)
        ),
        None => format!("printf '%s\\n' {}", quoted(&message.to_string())),
    }
}

/// `message` either side of its id, where it answers the client's request
/// of that number: the client names its requests itself, so the stand-in
/// answers under the id it read.
fn answered(message: &Value) -> Option<(String, u64, String)> {
    let number = message.get("id")?.as_u64()?;
    if message.get("method").is_some() {
        return None;
    }
    let mut marked = message.clone();
    *marked.get_mut("id")? = json!("@id@");
    let text = marked.to_string();
    let (before, after) = text.split_once(r#""@id@""#)?;
    Some((before.to_owned(), number, after.to_owned()))
}

/// A FIFO at `path`, for a stand-in's child to hold open.
pub(crate) fn fifo(path: &Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
}
