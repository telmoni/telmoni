//! A stand-in agent for the suites: a shell script that plays one side of
//! the protocol from a list of steps. The client numbers its requests from
//! 1, so a script answers `initialize` as 1, `session/new` as 2 and the
//! prompts from 3.

#![allow(dead_code, reason = "each suite uses its own part")]

use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

use serde_json::{Value, json};
use telmoni::chat::Event;

pub(crate) mod told;

/// Holds a chat fed by `sender`, and ends one that waits for what never
/// comes: whether it had to, so that its test fails where it would hang.
pub(crate) fn watched<T>(sender: &Sender<Event>, held: impl FnOnce() -> T) -> (T, bool) {
    let (over, waits) = channel::<()>();
    let sender = sender.clone();
    let watch = std::thread::spawn(move || {
        let waited = waits.recv_timeout(Duration::from_secs(20));
        let stuck = waited == Err(RecvTimeoutError::Timeout);
        if stuck {
            for event in [Event::InputClosed, Event::Interrupt, Event::Interrupt] {
                let _ = sender.send(event);
            }
        }
        stuck
    });
    let held = held();
    drop(over);
    (held, watch.join().unwrap())
}

/// One writer for what the chat draws and for what it shows beside that, as
/// a program's output and errors go to one place: in the order they come.
pub(crate) struct Shared<'a, T>(pub(crate) &'a RefCell<T>);

impl<T: Write> Write for Shared<'_, T> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.borrow_mut().flush()
    }
}

/// One thing the stand-in does, in order.
pub(crate) enum Step {
    /// Reads a line and fails the script unless it holds each of these
    /// texts: a message's keys come in no promised order.
    Expect(Vec<String>),
    /// A line of the script's own.
    Shell(String),
    /// Keeps every line it reads from here on in this file, one it did not
    /// expect and those that come before its input closes too: what a test
    /// says an agent was sent, or was not, is read from there.
    Keep(PathBuf),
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

pub(crate) fn prompt(text: &str) -> Step {
    expect_all(&[
        r#""method":"session/prompt""#,
        r#""sessionId":"s1""#,
        r#""type":"text""#,
        &format!(r#""text":"{text}""#),
    ])
}

fn offer_v2() -> Step {
    expect_all(&[
        r#""method":"initialize""#,
        r#""protocolVersion":2"#,
        r#""capabilities":{}"#,
        r#""info":{"#,
        r#""name":"telmoni""#,
    ])
}

/// [`opening`] by an agent called `title` that speaks v2.
pub(crate) fn opening_v2(title: &str) -> Vec<Step> {
    vec![
        offer_v2(),
        Step::Send(json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":2,
            "info":{"name":title,"version":"1"},"capabilities":{"session":{}}}})),
        expect(r#""method":"session/new""#),
        Step::Send(json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}})),
    ]
}

/// A v2 agent's answer to the prompt `id`: its session has it, as `message`.
pub(crate) fn taken(id: u64, message: &str) -> Step {
    Step::Send(json!({"jsonrpc":"2.0","id":id,"result":{"messageId":message}}))
}

/// Whether a v2 agent is at work, and how that ended where it says.
pub(crate) fn state(state: &str, reason: Option<&str>) -> Step {
    update("state_update", json!({"state":state,"stopReason":reason}))
}

/// A piece of the message `id` of a v2 agent's.
pub(crate) fn says(id: &str, text: &str) -> Step {
    update(
        "agent_message_chunk",
        json!({"messageId":id,"content":{"type":"text","text":text}}),
    )
}

/// An agent that speaks `v2`, or v1, and is at work on the message "go",
/// which its session has as `u1`.
pub(crate) fn begun(v2: bool) -> Vec<Step> {
    let mut steps = if v2 { opening_v2("Fake") } else { opening() };
    steps.push(prompt("go"));
    if v2 {
        steps.extend([taken(3, "u1"), state("running", None)]);
    }
    steps
}

/// The end of the turn of the request `id`, for `reason`.
pub(crate) fn over(v2: bool, id: u64, reason: &str) -> Step {
    if v2 {
        state("idle", Some(reason))
    } else {
        done(id, reason)
    }
}

/// `said`, of its session, as of the session `id`.
pub(crate) fn within(id: &str, said: Step) -> Step {
    let Step::Send(mut message) = said else {
        panic!("only a message is said");
    };
    message["params"]["sessionId"] = json!(id);
    Step::Send(message)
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
    asked_with_methods(state, options, json!([]))
}

pub(crate) fn asked_with_methods(state: &str, options: Value, methods: Value) -> Vec<Step> {
    vec![
        expect(r#""method":"initialize""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": {
            "protocolVersion": 1,
            "agentInfo": { "name": "fake", "title": "Fake", "version": "1.0" },
            "authMethods": methods,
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

/// `said` with the folder the agent works in, which only the stand-in knows,
/// for each `@work@`: the protocol has the whole path of a file.
pub(crate) fn at_work(said: &Step) -> Step {
    let Step::Send(said) = said else {
        unreachable!()
    };
    let said = quoted(&said.to_string()).replace("@work@", "'\"$PWD\"'");
    Step::Shell(format!("printf '%s\\n' {said}"))
}

/// The agent's own word that it changed the file `path`, from the folder it
/// works in: the text it replaced, none for all of it, and the text it put
/// there.
pub(crate) fn reports(path: &str, old: Option<&str>, new: &str) -> Step {
    static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    at_work(&update(
        "tool_call",
        json!({ "toolCallId": format!("call-{call}"), "kind": "edit",
            "title": format!("Edit {path}"), "status": "completed",
            "content": [{ "type": "diff", "path": format!("@work@/{path}"),
                "oldText": old, "newText": new }] }),
    ))
}

/// The agent's own word that it renamed the file `was` to `is` with `pieces`
/// of its text replaced, as one that patches files gives it: a change to the
/// new name for each piece, an empty one where there is none, and both names
/// as the call's places.
pub(crate) fn reports_rename(was: &str, is: &str, pieces: &[(&str, &str)]) -> Step {
    static CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nothing = [("", "")];
    let pieces = if pieces.is_empty() { &nothing } else { pieces };
    let content: Vec<Value> = pieces
        .iter()
        .map(|(old, new)| {
            json!({ "type": "diff", "path": format!("@work@/{is}"),
                "oldText": old, "newText": new })
        })
        .collect();
    let places = [was, is].map(|path| json!({ "path": format!("@work@/{path}") }));
    at_work(&update(
        "tool_call",
        json!({ "toolCallId": format!("rename-{call}"), "kind": "edit",
            "title": "Editing files", "status": "completed",
            "locations": places, "content": content }),
    ))
}

/// The agent writes `new` to the file `path`, which held `old`, if anything,
/// and [`reports`] it, as it does an edit made with its own tools.
pub(crate) fn edit(path: &str, old: Option<&str>, new: &str) -> Step {
    let Step::Shell(said) = reports(path, old, new) else {
        unreachable!()
    };
    let (new, path) = (quoted(new), quoted(path));
    Step::Shell(format!("printf '%s' {new} >{path}\n{said}"))
}

/// The messages kept in `file` by [`Step::Keep`], in the order they came.
pub(crate) fn kept(file: &Path) -> Vec<Value> {
    let kept = std::fs::read_to_string(file).unwrap_or_default();
    kept.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The texts of each prompt kept in `file`, in order: all an agent was sent.
pub(crate) fn prompts(file: &Path) -> Vec<Vec<String>> {
    kept(file)
        .iter()
        .filter(|message| message["method"] == "session/prompt")
        .map(|message| {
            assert_eq!(message["params"]["sessionId"], "s1", "{message}");
            let blocks = message["params"]["prompt"].as_array().unwrap();
            blocks
                .iter()
                .map(|block| {
                    assert_eq!(block["type"], "text", "{message}");
                    block["text"].as_str().unwrap().to_owned()
                })
                .collect()
        })
        .collect()
}

/// The end of the turn request `id` began.
pub(crate) fn done(id: u64, stop_reason: &str) -> Step {
    Step::Send(json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": stop_reason } }))
}

/// `text` as one word of a shell's.
pub(crate) fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Writes the stand-in to `path` and makes it executable. Its commands are
/// named by path, since a suite's sandbox has no `PATH` to find them on. ⚠ It
/// waits a moment with each message: files are dated by a clock that runs a
/// little behind, and what a turn makes is to be dated after it began.
pub(crate) fn plant_agent(path: &Path, steps: &[Step]) {
    use std::os::unix::fs::PermissionsExt;
    let mut script = String::from(
        "#!/bin/sh\n\
         kept=/dev/null\n\
         expect() {\n  IFS= read -r line || exit 7\n  \
         printf '%s\\n' \"$line\" >>\"$kept\"\n  \
         case \"$line\" in *'\"method\":\"session/prompt\"'*) /bin/sleep 0.02 ;; esac\n  \
         for text in \"$@\"; do\n    \
         case \"$line\" in\n      *\"$text\"*) ;;\n      \
         *) echo \"unexpected: $line\" >&2; exit 9 ;;\n    esac\n  done\n}\n",
    );
    for step in steps {
        let line = match step {
            Step::Expect(texts) => {
                let texts: Vec<String> = texts.iter().map(|text| quoted(text)).collect();
                format!("expect {}", texts.join(" "))
            }
            Step::Shell(line) => line.clone(),
            Step::Keep(file) => format!("kept={}", quoted(&file.to_string_lossy())),
            Step::Send(message) => format!("printf '%s\\n' {}", quoted(&message.to_string())),
            Step::Raw(line) => format!("printf '%s\\n' {}", quoted(line)),
            Step::HoldOpen(fifo) => format!(
                "(exec 3>{}; while :; do /bin/sleep 3600; done) &",
                quoted(&fifo.to_string_lossy())
            ),
            Step::Exit(status) => format!("exit {status}"),
            Step::UntilInputCloses => "/bin/cat >>\"$kept\"".to_owned(),
        };
        script.push_str(&line);
        script.push('\n');
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A FIFO at `path`, for a stand-in's child to hold open.
pub(crate) fn fifo(path: &Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
}
