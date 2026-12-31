//! One running agent: a child process, JSON-RPC over its input and output, a
//! message a line.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, channel, sync_channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::message::{Incoming, METHOD_NOT_FOUND, RpcError};
use crate::keeper;
use crate::keeper::{Below, GRACE, Hold};

/// How many messages wait for an agent that is not reading them: one that
/// has not read so many takes no more.
const UNREAD: usize = 256;

/// The longest message an agent may send, in bytes: one with no end would
/// fill the memory.
const LONGEST: u64 = 64 << 20;

/// How long an agent that has exited is given for its last lines to be read.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// A running agent. Dropped, it is stopped.
///
/// ⚠ Nothing sent to it waits for it to read, or fails: one that takes no
/// more says so by [`Incoming::Closed`], once, whatever it does after.
pub struct Process {
    /// What waits to be written to it; none once it is told no more.
    outbox: Option<SyncSender<String>>,
    /// Says that it is closed, unless that has been said.
    close: Arc<dyn Fn() + Send + Sync>,
    /// Signalled, then closed, once it and all it started have ended.
    exited: Receiver<()>,
    /// What ends it; none once it has been let go.
    hold: Option<Hold>,
    /// The process that was started: its keeper, where it has one.
    id: u32,
    next_id: u64,
}

impl std::fmt::Debug for Process {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Process").finish_non_exhaustive()
    }
}

impl Process {
    /// Starts `command` in `cwd` and hands `sink` each message it sends and
    /// then [`Incoming::Closed`], from threads that end with it. `keeper` is
    /// this binary, run as the process that ends the agent and all it
    /// started, even if this one dies first.
    pub fn start(
        command: &Path,
        args: &[String],
        cwd: &Path,
        keeper: Option<&Path>,
        sink: impl Fn(Incoming) + Send + Sync + 'static,
    ) -> Result<Self> {
        let mut start = Command::new(command);
        start.args(args);
        Self::start_command(start, cwd, keeper, sink)
    }

    /// Like [`Self::start`], with the environment specified by a registry build.
    pub fn start_command(
        mut start: Command,
        cwd: &Path,
        keeper: Option<&Path>,
        sink: impl Fn(Incoming) + Send + Sync + 'static,
    ) -> Result<Self> {
        start.current_dir(cwd);
        let named = format!("starting {}", Path::new(start.get_program()).display());
        let (mut child, hold) = keeper::start(start, keeper).context(named)?;
        let id = child.id();
        let mut stdin = child.stdin.take().context("the agent has no input")?;
        let stdout = child.stdout.take().context("the agent has no output")?;
        let sink = Arc::new(sink);
        // `Closed` is said once, by whichever thread learns of it first.
        let closed = AtomicBool::new(false);
        let closer = Arc::clone(&sink);
        let close: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if !closed.swap(true, Ordering::SeqCst) {
                closer(Incoming::Closed);
            }
        });
        // Written by a thread of its own, since an agent that reads nothing
        // would hold up whoever writes.
        let (outbox, waiting) = sync_channel::<String>(UNREAD);
        let unread = Arc::clone(&close);
        std::thread::spawn(move || {
            for line in waiting {
                let written = stdin
                    .write_all(line.as_bytes())
                    .and_then(|()| stdin.flush());
                if written.is_err() {
                    unread();
                    return;
                }
            }
        });
        let (read, all_read) = channel::<()>();
        let said_all = Arc::clone(&close);
        std::thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            // Bytes, not text: one that is no UTF-8 must not end the reading.
            let mut line = Vec::new();
            while (&mut stdout)
                .take(LONGEST)
                .read_until(b'\n', &mut line)
                .is_ok_and(|read| read > 0 && (line.ends_with(b"\n") || (read as u64) < LONGEST))
            {
                if let Some(message) = parse(&String::from_utf8_lossy(&line)) {
                    sink(message);
                }
                line.clear();
            }
            // An agent whose output has ended can say no more, running or not.
            said_all();
            drop(read);
        });
        let (exit, exited) = channel::<()>();
        let gone = Arc::clone(&close);
        let after = hold.after();
        std::thread::spawn(move || {
            after(child.wait());
            let _ = exit.send(());
            // Its last lines first; but something it started may hold its
            // output open long after it, and the chat must not wait on that.
            let _ = all_read.recv_timeout(LAST_WORDS);
            gone();
        });
        Ok(Self {
            outbox: Some(outbox),
            close,
            exited,
            hold: Some(hold),
            id,
            next_id: 0,
        })
    }

    /// The id of the process that is there while anything of the agent is: its
    /// keeper, or itself where it has none.
    pub(crate) fn id(&self) -> u32 {
        self.id
    }

    /// All that runs of what it started, as [`keeper::below`] has it.
    pub(crate) fn below(&self) -> Vec<Below> {
        keeper::below(self.id)
    }

    /// Whether `one` of those has outlived what started it: that is then its
    /// keeper's, as it is itself. ⚠ Not known where it has none.
    pub(crate) fn is_left(&self, one: &Below) -> bool {
        let agent = self.hold.as_ref().and_then(Hold::kept);
        agent.is_some_and(|agent| one.parent == self.id && one.id != agent)
    }

    /// Sends a request and returns the id its response will carry.
    pub fn request(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    pub fn notify(&mut self, method: &str, params: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// Answers the agent's request `id`.
    pub fn respond(&mut self, id: &Value, result: Value) {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    /// Refuses the agent's request `id` as a method this client has not.
    pub fn refuse(&mut self, id: &Value) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": METHOD_NOT_FOUND, "message": "method not supported" },
        }));
    }

    fn send(&mut self, message: &Value) {
        let Some(outbox) = &self.outbox else {
            return;
        };
        let mut line = message.to_string();
        line.push('\n');
        if let Err(TrySendError::Full(_)) = outbox.try_send(line) {
            (self.close)();
        }
    }

    /// Ends the agent: its input closed, then time to exit, then it and all
    /// it started ended, so that nothing is left running.
    pub fn stop(&mut self) {
        Self::stop_all([self]);
    }

    /// [`Self::stop`] for several at once, each given the same time.
    pub fn stop_all<'a>(agents: impl IntoIterator<Item = &'a mut Self>) {
        let mut agents: Vec<&mut Self> = agents.into_iter().collect();
        agents.retain(|agent| agent.hold.is_some());
        for agent in &mut agents {
            agent.outbox = None;
        }
        let by = Instant::now() + GRACE;
        for agent in &agents {
            agent.exits_by(by);
        }
        for agent in &mut agents {
            if let Some(hold) = agent.hold.take() {
                hold.let_go();
            }
        }
        // A keeper gives what it ends the grace twice over.
        let by = Instant::now() + GRACE * 3;
        for agent in &agents {
            agent.exits_by(by);
        }
    }

    fn exits_by(&self, by: Instant) {
        // Signalled, or closed after it was: either way it has exited.
        let _ = self
            .exited
            .recv_timeout(by.saturating_duration_since(Instant::now()));
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One line from an agent as a message, if it is one.
fn parse(line: &str) -> Option<Incoming> {
    let message: Value = serde_json::from_str(line)
        .or_else(|_| serde_json::from_str(&mended(line)))
        .ok()?;
    let id = message.get("id").filter(|id| !id.is_null());
    let method = match message.get("method") {
        None | Some(Value::Null) => None,
        // ⚠ It is no answer either: its id is one of the agent's own.
        Some(method) => Some(method.as_str()?),
    };
    let params = || message.get("params").cloned().unwrap_or(Value::Null);
    match (method, id) {
        (Some(method), Some(id)) => Some(Incoming::Request {
            id: id.clone(),
            method: method.to_owned(),
            params: params(),
        }),
        (Some(method), None) => Some(Incoming::Notification {
            method: method.to_owned(),
            params: params(),
        }),
        (None, Some(id)) => {
            let id = id.as_u64()?;
            let error = message.get("error").filter(|error| !error.is_null());
            let result = match (error, message.get("result")) {
                // Conflicting replies cannot authorize a retry or confirm delivery.
                (Some(_), Some(result)) if !result.is_null() => Err(RpcError::unanswered(
                    "its answer held both a result and an error",
                )),
                (Some(error), _) => Err(RpcError::read(error)
                    .unwrap_or_else(|| RpcError::unanswered("its answer held a malformed error"))),
                (None, Some(result)) => Ok(result.clone()),
                // ⚠ An answer has one or the other: this one says nothing.
                (None, None) => Err(RpcError::unanswered(
                    "its answer held neither a result nor an error",
                )),
            };
            Some(Incoming::Response { id, result })
        }
        (None, None) => None,
    }
}

/// `line`, of JSON, with each half of a character written by itself replaced:
/// text cut in the middle of one, as JavaScript cuts it, holds such a half,
/// and with it the message would not be read at all.
fn mended(line: &str) -> String {
    let unit = |escape: &str| {
        let code = escape.strip_prefix("\\u")?.get(..4)?;
        u16::from_str_radix(code, 16).ok()
    };
    let mut mended = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find('\\') {
        let (before, escape) = rest.split_at(at);
        let next = escape.get(6..).and_then(unit);
        let (kept, taken) = match (unit(escape), next) {
            (Some(0xd800..=0xdbff), Some(0xdc00..=0xdfff)) => (escape.get(..12), 12),
            (Some(0xd800..=0xdfff), _) => (Some("\\ufffd"), 6),
            // The backslash and what it is of, which can be another one.
            _ => {
                let end = escape.char_indices().nth(2);
                let end = end.map_or(escape.len(), |(at, _)| at);
                (escape.get(..end), end)
            }
        };
        mended.push_str(before);
        mended.push_str(kept.unwrap_or_default());
        rest = escape.get(taken..).unwrap_or_default();
    }
    mended.push_str(rest);
    mended
}

#[cfg(test)]
mod tests {
    use super::super::message::AUTH_REQUIRED;
    use super::*;

    /// Each kind of line an agent sends, and what is no message at all.
    #[test]
    fn lines_parse_by_their_id_and_method() {
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#),
            Some(Incoming::Response {
                id: 3,
                result: Ok(json!({ "stopReason": "end_turn" })),
            })
        );
        assert_eq!(
            parse(r#"{"id":4,"error":{"code":-32000,"message":"Authentication required"}}"#),
            Some(Incoming::Response {
                id: 4,
                result: Err(RpcError {
                    code: AUTH_REQUIRED,
                    message: "Authentication required".to_owned(),
                }),
            })
        );
        // Neither a result nor an error is no answer, and no refusal of the
        // agent's either; a result that is null is one.
        let Some(Incoming::Response { id: 3, result }) = parse(r#"{"jsonrpc":"2.0","id":3}"#)
        else {
            panic!("a response names the request it answers");
        };
        assert_eq!(result.unwrap_err().code, None);
        assert_eq!(
            parse(r#"{"id":3,"result":null}"#),
            Some(Incoming::Response {
                id: 3,
                result: Ok(Value::Null),
            })
        );
        assert_eq!(
            parse(r#"{"id":"a","method":"session/request_permission","params":{"x":1}}"#),
            Some(Incoming::Request {
                id: json!("a"),
                method: "session/request_permission".to_owned(),
                params: json!({ "x": 1 }),
            })
        );
        assert_eq!(
            parse(r#"{"method":"session/update"}"#),
            Some(Incoming::Notification {
                method: "session/update".to_owned(),
                params: Value::Null,
            })
        );
        // An error that is null beside a result is no refusal.
        assert_eq!(
            parse(r#"{"id":5,"result":{"a":1},"error":null}"#),
            Some(Incoming::Response {
                id: 5,
                result: Ok(json!({ "a": 1 })),
            })
        );
        for line in [
            "",
            "not json",
            "{}",
            r#"{"id":null}"#,
            r#"{"id":"x","result":1}"#,
            // What has a method is no answer, whatever that is.
            r#"{"id":3,"method":5}"#,
            r#"{"id":3,"method":["session/update"],"result":{"stopReason":"end_turn"}}"#,
            // A message is one object.
            "3",
            "null",
            r#""text""#,
            r#"[{"id":3,"result":{"stopReason":"end_turn"}}]"#,
        ] {
            assert_eq!(parse(line), None, "{line}");
        }
    }

    /// Why an agent refused is all it gave as the reason. The official SDKs
    /// say only "Internal error" of a failure of the agent's own, and keep
    /// what went wrong beside that. An error with no code or no message is
    /// none by JSON-RPC: its reason is told, and nothing rests on its code.
    #[test]
    fn a_refusal_is_told_with_the_reason_kept_beside_it() {
        for (error, why) in [
            (
                json!({ "code": -32603, "message": "over\n  its limit" }),
                "over its limit",
            ),
            (
                json!({ "message": "Internal error", "data": { "details": "spawn codex\nENOENT" } }),
                "Internal error: spawn codex ENOENT",
            ),
            (
                json!({ "message": "Internal error", "data": "no such model" }),
                "Internal error: no such model",
            ),
            (
                json!({ "message": "Internal error.", "data": { "message": "Turn failed." } }),
                "Internal error: Turn failed.",
            ),
            (
                json!({ "message": "Internal error",
                    "data": { "type": "error", "error": { "type": "busy", "message": "Overloaded" } } }),
                "Internal error: Overloaded",
            ),
            // Said once, and nothing made up of what is no text.
            (
                json!({ "message": "Not started: no key", "data": { "details": "no key" } }),
                "Not started: no key",
            ),
            (
                json!({ "message": "Invalid params", "data": { "details": 7, "path": ["a"] } }),
                "Invalid params",
            ),
            (json!({ "data": { "details": "no key" } }), "no key"),
            (
                json!({ "code": -32603, "message": " ", "data": { "details": "" } }),
                "it gave no reason",
            ),
            (
                json!({ "code": -32602, "data": { "details": "no key" } }),
                "no key",
            ),
            (json!({ "code": "x", "message": "busy" }), "busy"),
            (json!("busy"), "busy"),
            (
                json!({ "code": -32602 }),
                "its answer held a malformed error",
            ),
            (json!(5), "its answer held a malformed error"),
        ] {
            let line = json!({ "id": 1, "error": error }).to_string();
            let Some(Incoming::Response { id: 1, result }) = parse(&line) else {
                panic!("a response names the request it answers");
            };
            let refused = result.unwrap_err();
            assert_eq!(refused.message, why, "{line}");
            let code = error.get("message").and(error["code"].as_i64());
            assert_eq!(refused.code, code, "{line}");
        }
    }

    /// Text cut in the middle of a character, as an agent in JavaScript cuts
    /// it, leaves half of one: that half alone is lost, never the message.
    #[test]
    fn half_a_character_costs_a_message_nothing_else() {
        let said = |text: &str| {
            let line = format!(r#"{{"id":1,"result":"{text}"}}"#);
            match parse(&line) {
                Some(Incoming::Response { id: 1, result }) => {
                    result.unwrap().as_str().map(str::to_owned)
                }
                _ => None,
            }
        };
        for (sent, heard) in [
            (r"go \ud83d", "go \u{fffd}"),
            (r"\uDE80 on", "\u{fffd} on"),
            (r"\ud83d\ud83d\ude80 \ud83d", "\u{fffd}\u{1f680} \u{fffd}"),
            // The text of an escape is no escape, and others stay as they are.
            (r"\\ud83d \u00e9\n \ud83d", "\\ud83d \u{e9}\n \u{fffd}"),
        ] {
            assert_eq!(said(sent).as_deref(), Some(heard), "{sent}");
        }
        // Half of one is not all that can be wrong.
        assert_eq!(said(r"\ud83d \u12"), None);
        assert_eq!(said("\\\u{e9} \\ud83d"), None);
    }
}
