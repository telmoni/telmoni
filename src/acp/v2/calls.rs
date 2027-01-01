//! What a session tells of: what one of either version does, its tool calls a
//! piece at a time, the terminals they show, and what goes on in the
//! background.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Value, json};

use super::patch::{is_whole, parts};
use crate::acp::shared::call::{How, Part, Printed, Said, names_a_kind};
use crate::acp::shared::event::{AgentEvent, Call, Kind, Ongoing, Permission, Status};
use crate::acp::shared::message::each;
use crate::acp::shared::session::{Asked, Goes};
use crate::acp::shared::updates::{Happened, Told};
use crate::acp::text;

/// What one session has told of.
pub(super) struct Calls {
    pub(super) told: Told,
    /// What each terminal has printed, by its id.
    terminals: HashMap<String, Terminal>,
    /// All that it last said goes on in the background, where it has.
    pub(super) background: Option<Vec<Ongoing>>,
    /// A command can be approved before the provider gives it a call id.
    commands: Vec<Command>,
}

struct Command {
    /// None once approved. A refusal or withdrawal removes it altogether.
    request: Option<Value>,
    asked: Arc<Call>,
    /// Calls that began after this approval but have yet to report their input.
    awaiting: HashSet<String>,
}

impl Command {
    fn matches(&mut self, call: &Call, starts: bool) -> bool {
        if self.request.is_some() || !call.has_begun() {
            return false;
        }
        let waiting = self.awaiting.remove(&call.id);
        if !(starts || waiting)
            || call.was_asked_for()
            || call.status == Status::Cancelled
            || !matches!(call.kind, Kind::Execute | Kind::Other)
        {
            return false;
        }
        if call
            .input
            .as_ref()
            .is_none_or(|input| input["command"].is_null())
        {
            if !call.status.is_over() {
                self.awaiting.insert(call.id.clone());
            }
            return false;
        }
        let (Some(asked), Some(ran)) = (&self.asked.input, &call.input) else {
            return false;
        };
        asked["command"] == ran["command"] && (ran["cwd"].is_null() || asked["cwd"] == ran["cwd"])
    }
}

#[derive(Default)]
struct Terminal {
    printed: Printed,
    /// The beginning of a character whose end is yet to come.
    begun: Vec<u8>,
    exited: bool,
}

impl Terminal {
    /// Takes `bytes`, the next it prints: the text that is whole by them.
    fn prints(&mut self, bytes: &[u8]) -> String {
        let mut all = std::mem::take(&mut self.begun);
        all.extend(bytes);
        self.begun = all.split_off(all.len() - unfinished(&all));
        let text = String::from_utf8_lossy(&all).into_owned();
        self.printed.add(&text);
        text
    }

    fn clear(&mut self) {
        (self.printed, self.begun) = Default::default();
    }

    /// It prints no more: what was begun of a character stays so.
    fn exits(&mut self) {
        self.exited = true;
        if !self.begun.is_empty() {
            self.printed.add("\u{fffd}");
            self.begun.clear();
        }
    }
}

/// How many of the last of `bytes` begin a character that ends past them.
fn unfinished(bytes: &[u8]) -> usize {
    let last = bytes.utf8_chunks().last();
    let last = last.map_or_default(|last| last.invalid());
    let begun = std::str::from_utf8(last).is_err_and(|why| why.error_len().is_none());
    if begun { last.len() } else { 0 }
}

/// What the ones of `terminals` that `call` shows have printed, and whether
/// more can be `running` on there.
fn printed(terminals: &HashMap<String, Terminal>, call: &Call, running: bool) -> Option<Printed> {
    let shown = call.terminals().filter_map(|id| terminals.get(id));
    Printed::by(shown.map(|terminal| &terminal.printed), running)
}

/// Whether one of `terminals` that `call` shows has yet to exit.
fn runs_on(terminals: &HashMap<String, Terminal>, call: &Call) -> bool {
    let mut shown = call.terminals().filter_map(|id| terminals.get(id));
    shown.any(|terminal| !terminal.exited)
}

/// What `call` says of a tool call. ⚠ What is null is taken back.
fn said(call: &Value) -> Said {
    Said::read(call, true, parts, is_whole)
}

impl Calls {
    pub(super) fn new(session: &str) -> Self {
        Self {
            told: Told::new(session),
            terminals: HashMap::new(),
            background: None,
            commands: Vec::new(),
        }
    }

    /// What `update`, of its session, tells of.
    pub(super) fn read(&mut self, update: &Value) -> Vec<Happened> {
        let of = |key| text(update, key);
        let terminals = &self.terminals;
        match (of("sessionUpdate").unwrap_or_default(), of("toolCallId")) {
            ("tool_call_update", Some(id)) => {
                let said = said(update);
                let ends = said.status.is_some_and(Status::is_over);
                let commands = &mut self.commands;
                let starts = !commands.is_empty() && self.told.can_start(id);
                self.told.call(id, How::Reported, said, |call| {
                    if let Some(at) = commands
                        .iter_mut()
                        .position(|one| one.matches(call, starts))
                    {
                        call.answered(&commands.remove(at).asked, false);
                    }
                    // ⚠ Its end is told with what was printed by then: a
                    // terminal may never be said to exit.
                    let running = !ends && runs_on(terminals, call);
                    call.prints(printed(terminals, call, running))
                })
            }
            ("tool_call_content_chunk", Some(id)) => {
                let more = update.get("content").filter(|part| names_a_kind(part));
                let more = more.map(parts).unwrap_or_default();
                if more.is_empty() {
                    return Vec::new();
                }
                let said = Said {
                    more,
                    ..Said::default()
                };
                self.told.call(id, How::Reported, said, |call| {
                    call.prints(printed(terminals, call, runs_on(terminals, call)))
                })
            }
            // Nothing could be told of a call again that has no id.
            ("tool_call_update" | "tool_call_content_chunk", None) => Vec::new(),
            ("terminal_output_chunk", _) => {
                let data = of("data").and_then(decoded);
                let (Some(id), Some(bytes)) = (of("terminalId"), data) else {
                    return Vec::new();
                };
                let more = self.terminal(id).prints(&bytes);
                if more.is_empty() {
                    return Vec::new();
                }
                self.printed_on(id, Some(&more))
            }
            ("terminal_update", _) => {
                let Some(id) = of("terminalId") else {
                    return Vec::new();
                };
                let terminal = self.terminal(id);
                match update.get("output") {
                    Some(Value::Null) => terminal.clear(),
                    Some(all) => {
                        if let Some(all) = text(all, "data").and_then(decoded) {
                            terminal.clear();
                            terminal.prints(&all);
                        }
                    }
                    None => {}
                }
                if update.get("exitStatus").is_some_and(|exit| !exit.is_null()) {
                    terminal.exits();
                }
                self.printed_on(id, None)
            }
            _ => self.told.read(update),
        }
    }

    fn terminal(&mut self, id: &str) -> &mut Terminal {
        self.terminals.entry(id.to_owned()).or_default()
    }

    /// What there is to tell of the calls that show `terminal`, which has
    /// printed `more`, or is not as it was.
    fn printed_on(&mut self, terminal: &str, more: Option<&str>) -> Vec<Happened> {
        let terminals = &self.terminals;
        let mut happened = Vec::new();
        for id in self.told.showing(terminal) {
            let nothing = Said::default();
            happened.extend(self.told.call(&id, How::Reported, nothing, |call| {
                let running = runs_on(terminals, call);
                match more {
                    Some(more) if call.terminals().count() == 1 => {
                        call.prints_more(more, running);
                        true
                    }
                    _ => call.prints(printed(terminals, call, running)),
                }
            }));
        }
        happened
    }

    /// Takes `request` to allow what `params` say. ⚠ What is no call is said
    /// to be there all the same.
    pub(super) fn asked(&mut self, request: Permission, params: &Value) -> Asked {
        let subject = &params["subject"];
        let nothing = Said::default;
        let (id, said, own) = match text(subject, "type") {
            Some("tool_call") => {
                let call = &subject["toolCall"];
                (text(call, "toolCallId"), said(call), nothing())
            }
            // By the protocol that is no update of the call it is of.
            Some("command") => {
                let input = json!({ "command": subject["command"], "cwd": subject["cwd"] });
                let own = Said {
                    kind: Some(Kind::Execute),
                    input: Some(Some(input)),
                    ..nothing()
                };
                (text(subject, "toolCallId"), nothing(), own)
            }
            _ if subject.is_null() => (None, nothing(), nothing()),
            kind => {
                let shown = Part::read(&json!({ "type": kind }));
                let own = Said {
                    content: Some(shown.into_iter().collect()),
                    ..nothing()
                };
                (None, nothing(), own)
            }
        };
        let standalone = id.is_none() && own.kind == Some(Kind::Execute);
        let asked = self.told.asked(request, id, false, said, own);
        if standalone {
            self.commands.push(Command {
                request: Some(asked.request.id.clone()),
                asked: Arc::clone(&asked.request.call),
                awaiting: HashSet::new(),
            });
        }
        asked
    }

    pub(super) fn answered(&mut self, id: &Value, refuses: Option<bool>) -> Option<Vec<Happened>> {
        if let Some(at) = self
            .commands
            .iter()
            .position(|one| one.request.as_ref() == Some(id))
        {
            if refuses == Some(false) {
                self.commands[at].request = None;
            } else {
                self.commands.remove(at);
            }
            return (refuses == Some(true)).then(Vec::new);
        }
        self.told.answered(id, refuses)
    }

    pub(super) fn forget_commands(&mut self) {
        self.commands.clear();
    }

    /// Lets go of what its calls held that are over, and of what their
    /// terminals printed, but for what goes on: by its own list, or among
    /// `going`, the calls of each session that do by any other word.
    pub(super) fn lets_go(&mut self, going: &[(Arc<str>, String)]) {
        let listed = self.background.as_deref().unwrap_or_default();
        let exited = |id: &str| self.terminals.get(id).is_some_and(|on| on.exited);
        let runs = |id: &str| is_listed(listed, id) && !exited(id);
        let session = Arc::clone(self.told.session());
        let goes = |call: &Call| {
            going
                .iter()
                .any(|(of, id)| *of == session && *id == call.id)
        };
        self.told
            .lets_go(|call| call.terminals().any(runs) || goes(call));
        let told = &self.told;
        let kept = |id: &String| !told.showing(id).is_empty() || is_listed(listed, id);
        self.terminals.retain(|id, _| kept(id));
    }

    /// Whether the terminal `id` was said to print no more.
    pub(super) fn exited(&self, id: &str) -> bool {
        let terminal = self.terminals.get(id);
        terminal.is_some_and(|terminal| terminal.exited)
    }

    /// What `update`, of the state of its session, tells of what goes on in
    /// the background: each time all of it. ⚠ Where that is not said, nothing
    /// is known of it, which is no word that there is none.
    pub(super) fn state(&mut self, update: &Value) -> Vec<Happened> {
        let Some(all) = listed(update) else {
            return Vec::new();
        };
        let before = self.background.replace(all.clone()).unwrap_or_default();
        let mut happened = Vec::new();
        // By the protocol what rests then and is not among it was given up.
        if text(update, "state") == Some("idle") {
            happened = self.settle(true);
        }
        if all != before {
            happened.extend(self.told.now(AgentEvent::Background(all)));
        }
        happened
    }

    /// Gives up the calls of its turn that are not over, or `all`, but those
    /// it said go on in the background.
    pub(super) fn settle(&mut self, all: bool) -> Vec<Happened> {
        let listed = self.background.as_deref().unwrap_or_default();
        // ⚠ As it rests, one of a kind that is not known may be any of them.
        // A stop is for all of its turn that is not listed by its id.
        if all && listed.iter().any(|one| matches!(one, Ongoing::Other(_))) {
            return Vec::new();
        }
        self.told.settle(all, |call| is_among(listed, call))
    }

    /// Its calls that show a terminal which was not said to print no more:
    /// what such a one runs can still run.
    pub(super) fn printing(&self) -> Vec<Goes> {
        let prints = |call: &Call| call.terminals().any(|id| !self.exited(id));
        let calls = self.told.those(prints);
        let goes = |call| Goes::Call(Arc::clone(self.told.session()), Arc::clone(call));
        calls.map(goes).collect()
    }

    /// Its agent is gone: nothing goes on any more, and no terminal prints.
    pub(super) fn ends(&mut self) -> Vec<Happened> {
        for terminal in self.terminals.values_mut() {
            terminal.exited = true;
        }
        let mut happened = self.told.ends();
        if self.background.take().is_some_and(|all| !all.is_empty()) {
            happened.extend(self.told.now(AgentEvent::Background(Vec::new())));
        }
        happened
    }
}

/// All that `update`, of the state of a session, says goes on in the
/// background there: none where it says nothing of that, or what nobody can
/// read.
pub(super) fn listed(update: &Value) -> Option<Vec<Ongoing>> {
    update.get("background").and_then(|all| each(all, ongoing))
}

/// Whether `listed` has the terminal `id`.
fn is_listed(listed: &[Ongoing], id: &str) -> bool {
    let its = |one: &Ongoing| matches!(one, Ongoing::Terminal(listed) if listed == id);
    listed.iter().any(its)
}

/// Whether `call` goes on by what is `listed`.
fn is_among(listed: &[Ongoing], call: &Call) -> bool {
    listed.iter().any(|one| match one {
        Ongoing::Call(id) => *id == call.id,
        Ongoing::Terminal(id) => call.shows_terminal(id),
        Ongoing::Agent(_) | Ongoing::Other(_) => false,
    })
}

/// One of the things that a session says go on in the background. ⚠ None
/// where it does not say which: by the protocol that is not one of a kind
/// that is not known.
fn ongoing(item: &Value) -> Option<Ongoing> {
    let id = |key| text(item, key).map(str::to_owned);
    match text(item, "type")? {
        "tool_call" => id("toolCallId").map(Ongoing::Call),
        "terminal" => id("terminalId").map(Ongoing::Terminal),
        "subagent" => id("sessionId").map(Ongoing::Agent),
        kind => Some(Ongoing::Other(kind.to_owned())),
    }
}

/// The bytes `text` is in base64; none where it is none.
fn decoded(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let (mut held, mut bits) = (0u32, 0);
    for letter in text.trim_end_matches('=').bytes() {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        held = held << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(u8::try_from(held >> bits & 0xff).ok()?);
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_terminal_printed_is_read_from_base64() {
        for (written, bytes) in [
            ("", Some(&b""[..])),
            ("Zg==", Some(b"f")),
            ("Zm8=", Some(b"fo")),
            ("Zm9v", Some(b"foo")),
            ("+/8A", Some(&[0xfb, 0xff, 0])),
            ("Zm9v\n", None),
            ("Zm-_", None),
        ] {
            assert_eq!(decoded(written).as_deref(), bytes, "{written:?}");
        }
    }

    #[test]
    fn a_state_taken_back_is_the_one_a_call_begins_in() {
        let mut calls = Calls::new("s1");
        let told = |status: Value| json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","status":status});
        let status = |happened: Vec<Happened>| match &happened[..] {
            [
                Happened {
                    event: AgentEvent::ToolCall(told),
                    ..
                },
            ] => told.call.status,
            other => panic!("{other:?}"),
        };
        let begun = told(json!("in_progress"));
        assert_eq!(status(calls.read(&begun)), Status::InProgress);
        assert_eq!(status(calls.read(&told(Value::Null))), Status::Pending);
        // What a request to allow the call says of it is read the same.
        assert_eq!(status(calls.read(&begun)), Status::InProgress);
        let asked = json!({"subject":{"type":"tool_call",
            "toolCall":{"toolCallId":"t1","status":null}}});
        let request = Permission::read(json!(1), &asked, None);
        let asks = calls.asked(request, &asked).request;
        assert_eq!(asks.call.status, Status::Pending);
        // What is left out was not said, and what stays as it was is no news.
        let update = json!({"sessionUpdate":"tool_call_update","toolCallId":"t1"});
        assert_eq!(calls.read(&update), []);
        assert_eq!(calls.read(&told(Value::Null)), []);
    }

    /// What a terminal printed is held as long as a call that shows it is, or
    /// as it is said to go on: another by its id begins with nothing.
    #[test]
    fn a_terminal_is_let_go_of_with_its_call() {
        let mut calls = Calls::new("s1");
        let shows = |id: &str, status: &str| {
            json!({"sessionUpdate":"tool_call_update","toolCallId":id,"status":status,
                "content":[{"type":"terminal","terminalId":"x"}]})
        };
        let prints =
            json!({"sessionUpdate":"terminal_output_chunk","terminalId":"x","data":"Zg=="});
        let rests = |all: Value| json!({"state":"idle","background":all});
        calls.read(&shows("t1", "in_progress"));
        calls.read(&prints);
        calls.lets_go(&[]);
        assert_eq!(calls.terminals.len(), 1);
        calls.read(&shows("t1", "completed"));
        calls.state(&rests(json!([{"type":"terminal","terminalId":"x"}])));
        calls.lets_go(&[]);
        assert_eq!(calls.terminals.len(), 1);
        assert!(calls.told.find(|call| call.id == "t1").is_some());
        calls.state(&rests(json!([])));
        calls.lets_go(&[]);
        assert_eq!(calls.terminals.len(), 0);
        calls.read(&shows("t2", "in_progress"));
        let call = calls.told.find(|call| call.id == "t2").unwrap();
        assert_eq!(call.output().text, "");
    }
}
