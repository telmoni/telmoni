//! A session with an agent that speaks v2, and those of the agents it starts.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use super::calls::{Calls, listed};
use super::subagent::Started;
use super::turn::Work;
use crate::acp::shared::event::{Call, Context, Ongoing, Permission};
use crate::acp::shared::session::{Asked, Goes, Left};
use crate::acp::shared::updates::Happened;
use crate::acp::{self, Offer, text};

/// The key an option of a session has its id under.
pub(crate) const OPTION_ID: &str = "configId";

/// Both are in that answer, and one that leaves some out has none.
pub(crate) const OPENS_WHOLE: bool = true;

/// Its modes are one of its options.
pub(crate) const HAS_MODE: bool = false;

/// `refusal` says only that its agent would not go on, unlike in v1.
pub(crate) const KEEPS_REFUSED: bool = true;

/// None are a session's own: an option holds them.
pub(crate) fn modes(_said: &Value) -> Option<Offer> {
    None
}

/// Whether `update` says that a session is at work, where it says how that
/// is. ⚠ A state this program does not know is work all the same.
fn at_work(update: &Value) -> Option<bool> {
    text(update, "state").map(|state| state != "idle")
}

/// Whether `update` tells that its session went to work. ⚠ Only the update
/// of its state does: were any other that holds a state taken for one, an
/// agent would keep its turn open for as long as it sent them.
pub(crate) fn went_to_work(update: &Value) -> bool {
    text(update, "sessionUpdate") == Some("state_update") && at_work(update) == Some(true)
}

pub(crate) struct Session {
    /// Whether it is at work, as its agent last said. ⚠ Kept from one turn to
    /// the next: it may work on something of its own in between.
    busy: bool,
    /// What its agent has told of there.
    calls: Calls,
    /// The agents that its agent started and what they did, each by its
    /// session.
    started: HashMap<String, Started>,
}

impl Session {
    pub(crate) fn new(id: &str) -> Self {
        Self {
            busy: false,
            calls: Calls::new(id),
            started: HashMap::new(),
        }
    }

    /// The session `id`, its own or that of an agent it started, and the turn
    /// that is in.
    fn told_by(&self, id: &str) -> (Arc<str>, Option<usize>) {
        let calls = self.started.get(id).map_or(&self.calls, |by| &by.calls);
        (Arc::clone(calls.told.session()), calls.told.turn)
    }

    /// Adds to `goes` what the session of `calls` last said goes on there, and
    /// what does in the session of each agent it names: every session once,
    /// by those `seen`.
    fn listed_in<'s>(&'s self, calls: &'s Calls, seen: &mut Vec<&'s str>, goes: &mut Vec<Goes>) {
        let call = |call: Option<&Arc<Call>>| match call {
            Some(call) => Goes::Call(Arc::clone(calls.told.session()), Arc::clone(call)),
            None => Goes::Unknown,
        };
        for one in calls.background.iter().flatten() {
            match one {
                Ongoing::Call(id) => {
                    let its = calls.told.find(|call| call.id == *id);
                    let over = its.is_some_and(|call| call.status.is_over());
                    if !over && !calls.told.was_over(id) {
                        goes.push(call(its));
                    }
                }
                Ongoing::Terminal(id) if calls.exited(id) => {}
                Ongoing::Terminal(id) => {
                    goes.push(call(calls.told.find(|call| call.shows_terminal(id))));
                }
                Ongoing::Agent(session) if seen.contains(&session.as_str()) => {}
                Ongoing::Agent(session) => {
                    seen.push(session);
                    match self.started.get(session) {
                        Some(child) => self.left_by(child, seen, goes),
                        None => goes.push(Goes::Agent(String::new())),
                    }
                }
                Ongoing::Other(_) => goes.push(Goes::Unknown),
            }
        }
    }

    /// Adds to `goes` what `child`, an agent that a list names, has going. ⚠
    /// It can rest while a command it ran still runs. Where it says what it
    /// has going, that alone counts once it rests: the list that names it may
    /// be older. Where it says nothing of that, a command of its that was not
    /// said to have ended goes on, and so does what an agent it started has
    /// going: without either it does only by a list that named it since it
    /// came to rest.
    fn left_by<'s>(&'s self, child: &'s Started, seen: &mut Vec<&'s str>, goes: &mut Vec<Goes>) {
        if !child.is_over() {
            goes.push(Goes::Agent(child.title.clone()));
        } else if child.calls.background.is_none() {
            let before = goes.len();
            goes.extend(child.calls.printing());
            let id = child.calls.told.session();
            let mut its: Vec<(&String, &Started)> = self.started.iter().collect();
            its.retain(|(_, one)| *one.by() == **id);
            its.sort_by_key(|(id, _)| *id);
            for (id, one) in its {
                if !seen.contains(&id.as_str()) {
                    seen.push(id);
                    self.left_by(one, seen, goes);
                }
            }
            if goes.len() == before && child.named_at_rest() {
                goes.push(Goes::Agent(child.title.clone()));
            }
        }
        self.listed_in(&child.calls, seen, goes);
    }

    /// How many agents were started one by the other down to the one in
    /// `session`.
    fn depth(&self, session: &str) -> usize {
        let by = |session: &&str| self.started.get(*session).map(Started::by);
        let above = std::iter::successors(Some(session), by);
        above.take(self.started.len() + 1).count() - 1
    }
}

impl acp::Session for Session {
    fn id(&self) -> &Arc<str> {
        self.calls.told.session()
    }

    fn is_its(&self, params: &Value) -> bool {
        text(params, "sessionId") == Some(self.id())
    }

    fn is_of(&self, params: &Value) -> bool {
        let started = |session| self.started.contains_key(session);
        self.is_its(params) || text(params, "sessionId").is_some_and(started)
    }

    fn heard(&mut self, params: &Value) -> Vec<Happened> {
        let (Some(session), Some(update)) = (text(params, "sessionId"), params.get("update"))
        else {
            return Vec::new();
        };
        let own = *session == **self.id();
        if !own && !self.started.contains_key(session) {
            return Vec::new();
        }
        let kind = text(update, "sessionUpdate").unwrap_or_default();
        if kind == "state_update"
            && let Some(all) = listed(update)
        {
            for (id, child) in &mut self.started {
                let names = |one: &Ongoing| matches!(one, Ongoing::Agent(named) if named == id);
                child.listed(session, all.iter().any(names));
            }
        }
        if kind == "subagent_update" {
            let id = text(update, "sessionId").filter(|id| **id != **self.id());
            let Some(id) = id else {
                return Vec::new();
            };
            let (by, turn) = self.told_by(session);
            let child = self.started.entry(id.to_owned());
            let child = child.or_insert_with(|| Started::new(&by, id, turn));
            let told = child.hear(update.get("title"), &update["state"], turn);
            return told.into_iter().collect();
        }
        let by = self.started.get(session).map(|child| child.by().to_owned());
        let turn = by.and_then(|by| self.told_by(&by).1);
        let Some(child) = self.started.get_mut(session) else {
            return match kind {
                "state_update" => self.calls.state(update),
                _ => self.calls.read(update),
            };
        };
        if kind != "state_update" {
            return child.calls.read(update);
        }
        // What it tells as it goes to work is of the turn it does so in, and
        // that it rests comes behind all it did.
        let begins = at_work(update) == Some(true);
        let mut happened: Vec<Happened> = Vec::new();
        if begins {
            happened.extend(child.hear(None, update, turn));
        }
        happened.extend(child.calls.state(update));
        if !begins {
            happened.extend(child.hear(None, update, turn));
        }
        happened
    }

    fn asked(&mut self, id: Value, params: &Value) -> Asked {
        let session = text(params, "sessionId").unwrap_or_default();
        let (calls, by) = match self.started.get_mut(session) {
            Some(child) => (&mut child.calls, Some(child.title.clone())),
            None => (&mut self.calls, None),
        };
        calls.asked(Permission::read(id, params, by), params)
    }

    fn answered(
        &mut self,
        session: &str,
        id: &Value,
        refuses: Option<bool>,
    ) -> Option<Vec<Happened>> {
        let calls = match self.started.get_mut(session) {
            Some(child) => &mut child.calls,
            None => &mut self.calls,
        };
        calls.answered(id, refuses)
    }

    /// ⚠ To stop a turn stops nothing that goes on beside it, nor an agent
    /// that was started: each says itself how it ended. By the protocol
    /// nothing is given up for any other end of a turn, but where the agent
    /// said what goes on beside it.
    fn settle(&mut self, left: Left) -> Vec<Happened> {
        match left {
            Left::Stopped => return self.calls.settle(false),
            Left::Failed => return Vec::new(),
            Left::Gone => {}
        }

        self.busy = false;
        let mut happened = self.calls.ends();
        for child in self.started.values_mut() {
            happened.extend(child.ends());
        }
        happened
    }

    /// ⚠ The last list of a session may be older than the word that something
    /// named there is over. And each session says only what goes on in it:
    /// one that no list names, or names no longer, can have a command going.
    /// What the session is at work on with no turn going on is its own, and
    /// no list names that.
    fn background(&self) -> Vec<Goes> {
        let (mut goes, mut seen) = (Vec::new(), vec![&**self.id()]);
        if self.busy && self.calls.told.turn.is_none() {
            goes.push(Goes::Itself);
        }
        self.listed_in(&self.calls, &mut seen, &mut goes);
        // An agent comes before those it started: its list is what names them.
        let mut rest: Vec<(&String, &Started)> = self.started.iter().collect();
        rest.sort_by_key(|(id, _)| (self.depth(id), *id));
        for (id, child) in rest {
            if !seen.contains(&id.as_str()) {
                seen.push(id);
                self.listed_in(&child.calls, &mut seen, &mut goes);
            }
        }
        goes
    }

    fn choosing(&self, option: &str, value: &str) -> Value {
        json!({ "sessionId": **self.id(), "configId": option, "type": "id", "value": value })
    }

    /// Lets go of what its calls held that are over, unless it is still at
    /// work, and those of each agent it started that is not. ⚠ Not of a call
    /// that still goes on beside the turns: what it prints is yet to be told.
    fn turn(&mut self, number: usize) -> Option<Work> {
        if !self.busy {
            let going = self.background();
            let going = going.iter().filter_map(|one| match one {
                Goes::Call(session, call) => Some((Arc::clone(session), call.id.clone())),
                _ => None,
            });
            let going: Vec<(Arc<str>, String)> = going.collect();
            self.calls.lets_go(&going);
            for child in self.started.values_mut().filter(|child| !child.busy()) {
                child.calls.lets_go(&going);
            }
        }
        // A session can ask about background work between turns too.
        self.rests();
        self.calls.told.turn = Some(number);
        Some(Work::new())
    }

    fn recalls(&mut self, context: Context) {
        self.calls.told.recalls(context);
    }

    fn rests(&mut self) {
        self.calls.told.turn = None;
        self.calls.forget_commands();
        for child in self.started.values_mut() {
            child.calls.forget_commands();
        }
    }

    fn state(&mut self, update: &Value) -> Option<bool> {
        let busy = at_work(update)?;
        let was = std::mem::replace(&mut self.busy, busy);
        (was != busy).then_some(busy)
    }

    fn busy(&self) -> bool {
        self.busy
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::Session as _;
    use crate::acp::shared::event::AgentEvent;
    use crate::acp::shared::session::Left;

    /// What names another session, or none, is not of this one, until its
    /// agent tells that it started the agent there.
    #[test]
    fn a_session_is_its_own_and_those_its_agent_started() {
        let says = |session: Value| {
            json!({ "sessionId": session, "update": {
            "sessionUpdate": "token_usage", "usage": { "totalTokens": 1 } } })
        };
        let (own, other) = (says(json!("s1")), says(json!("s2")));
        let mut session = Session::new("s1");
        for not_its in [&other, &says(Value::Null), &says(json!(1))] {
            assert!(!session.is_its(not_its), "{not_its}");
            assert!(!session.is_of(not_its), "{not_its}");
            assert_eq!(session.heard(not_its), [], "{not_its}");
        }
        session.heard(&json!({ "sessionId": "s1", "update": {
            "sessionUpdate": "subagent_update", "sessionId": "s2", "state": "running" } }));
        assert!(session.is_of(&other) && !session.is_its(&other));
        assert!(session.is_of(&own) && session.is_its(&own));
        for (its, id) in [(own, "s1"), (other, "s2")] {
            let heard = session.heard(&its);
            assert_eq!(heard.len(), 1, "{its}");
            assert_eq!(*heard[0].session, *id, "{its}");
        }
    }

    /// Only the update of a session's state tells that it went to work,
    /// and a state this program does not know is work.
    #[test]
    fn only_an_update_of_its_state_tells_that_a_session_went_to_work() {
        let says = |kind: &str, state: Value| json!({ "sessionUpdate": kind, "state": state });
        for state in ["running", "requires_action", "_compacting"] {
            assert!(went_to_work(&says("state_update", json!(state))), "{state}");
        }
        assert!(!went_to_work(&says("state_update", json!("idle"))));
        assert!(!went_to_work(&json!({ "sessionUpdate": "state_update" })));
        // Of a kind this program does not know, of others it does, and of none.
        for kind in ["_progress", "subagent_update", "tool_call_update"] {
            assert!(!went_to_work(&says(kind, json!("running"))), "{kind}");
        }
        assert!(!went_to_work(&json!({ "state": "running" })));
    }

    /// An agent that a started one starts is of the turn that one is in,
    /// whichever of the two says first that it is at work.
    #[test]
    fn an_agent_is_of_the_turn_of_the_one_that_started_it() {
        let of = |session: &str, update: Value| json!({ "sessionId": session, "update": update });
        let state = |says: &str| json!({ "sessionUpdate": "state_update", "state": says });
        let names = |id: &str, says: &str| {
            json!({ "sessionUpdate": "subagent_update", "sessionId": id, "title": id,
                "state": { "state": says } })
        };
        for told_by_itself in [false, true] {
            let mut session = Session::new("s1");
            session.turn(1);
            session.heard(&of("s1", names("s2", "running")));
            session.turn(2);
            let says = if told_by_itself { "unknown" } else { "running" };
            session.heard(&of("s2", names("s3", says)));
            session.heard(&of("s3", state("running")));
            let uses = json!({ "sessionUpdate": "token_usage", "usage": { "totalTokens": 1 } });
            let turns = |heard: Vec<Happened>| heard.iter().map(|one| one.turn).collect::<Vec<_>>();
            assert_eq!(turns(session.heard(&of("s3", uses))), [Some(1)]);
            // Set to work again, all it tells by that is of the turn it is in.
            session.heard(&of("s2", state("idle")));
            let mut works = state("running");
            works["background"] = json!([{ "type": "terminal", "terminalId": "x" }]);
            assert_eq!(turns(session.heard(&of("s2", works))), [Some(2), Some(2)]);
        }
    }

    /// What goes on beside a session's turns is what each session says of its
    /// own: an agent that was started can rest while a command it ran still
    /// runs. ⚠ A list that names one may be older than the word that it rests:
    /// only one that came since says that it still has something going.
    #[test]
    fn each_session_says_what_goes_on_there() {
        let of = |session: &str, update: Value| json!({ "sessionId": session, "update": update });
        let state = |says: &str, all: Option<Value>| {
            let mut update = json!({ "sessionUpdate": "state_update", "state": says });
            if let Some(all) = all {
                update["background"] = all;
            }
            update
        };
        let names = |id: &str, says: &str| {
            json!({ "sessionUpdate": "subagent_update", "sessionId": id,
                "title": format!("agent {id}"), "state": { "state": says } })
        };
        let ran = |terminal: &str| {
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": format!("c{terminal}"),
                "title": format!("on {terminal}"), "status": "completed",
                "content": [{ "type": "terminal", "terminalId": terminal }] })
        };
        let exits = |terminal: &str| {
            json!({ "sessionUpdate": "terminal_update", "terminalId": terminal,
                "exitStatus": { "exitCode": 0 } })
        };
        let agent = |id: &str| json!({ "type": "subagent", "sessionId": id });
        let on = |id: &str| json!({ "type": "terminal", "terminalId": id });
        let idle = |all: Value| state("idle", Some(all));
        let goes = |session: &Session| -> Vec<String> {
            let name = |one: &Goes| match one {
                Goes::Call(.., call) => call.title.clone(),
                Goes::Agent(title) if title.is_empty() => "an agent".to_owned(),
                Goes::Agent(title) => title.clone(),
                Goes::Unknown => "something".to_owned(),
                Goes::Itself => "itself".to_owned(),
            };
            session.background().iter().map(name).collect()
        };
        // Each row: what is said, a session and an update at a time, and what
        // goes on once the last of it is.
        type Row<'a> = (&'a str, Vec<(&'a str, Value)>, &'a [&'a str]);
        let begun = || vec![("s1", names("s2", "running")), ("s2", ran("x"))];
        let with = |more: Vec<(&'static str, Value)>| {
            let mut said = begun();
            said.extend(more);
            said
        };
        let rows: Vec<Row<'_>> = vec![
            (
                "it rests, its command listed, and is named then",
                with(vec![
                    ("s2", idle(json!([on("x")]))),
                    ("s1", idle(json!([agent("s2")]))),
                ]),
                &["on x"],
            ),
            (
                "the command exits: the list that names its agent is older",
                with(vec![
                    ("s2", idle(json!([on("x")]))),
                    ("s1", idle(json!([agent("s2")]))),
                    ("s2", exits("x")),
                ]),
                &[],
            ),
            (
                "it is named while it works",
                with(vec![("s1", idle(json!([agent("s2")])))]),
                &["agent s2"],
            ),
            (
                "and rests behind that, its command listed",
                with(vec![
                    ("s1", idle(json!([agent("s2")]))),
                    ("s2", idle(json!([on("x")]))),
                ]),
                &["on x"],
            ),
            (
                "it says nothing of what it has going, and is named as it rests",
                with(vec![
                    ("s2", state("idle", None)),
                    ("s1", idle(json!([agent("s2")]))),
                ]),
                &["on x"],
            ),
            (
                "its command exits: the agent that named it knew that it rested",
                with(vec![
                    ("s2", state("idle", None)),
                    ("s1", idle(json!([agent("s2")]))),
                    ("s2", exits("x")),
                ]),
                &["agent s2"],
            ),
            (
                "it says nothing of what it has going, and rests once it was named",
                with(vec![
                    ("s1", idle(json!([agent("s2")]))),
                    ("s2", state("idle", None)),
                ]),
                &["on x"],
            ),
            (
                "its command exits: the list that names it is older",
                with(vec![
                    ("s1", idle(json!([agent("s2")]))),
                    ("s2", state("idle", None)),
                    ("s2", exits("x")),
                ]),
                &[],
            ),
            (
                "it works again and rests: the list is older than that too",
                with(vec![
                    ("s2", exits("x")),
                    ("s2", state("idle", None)),
                    ("s1", idle(json!([agent("s2")]))),
                    ("s2", state("running", None)),
                    ("s2", state("idle", None)),
                ]),
                &[],
            ),
            (
                "it is at work, and has a command going beside that",
                with(vec![
                    ("s2", state("running", Some(json!([on("x")])))),
                    ("s1", idle(json!([agent("s2")]))),
                ]),
                &["agent s2", "on x"],
            ),
            (
                "nobody names it, and it lists its command",
                with(vec![
                    ("s2", idle(json!([on("x")]))),
                    ("s1", idle(json!([]))),
                ]),
                &["on x"],
            ),
            (
                "its agent says nothing of what goes on, and it lists its command",
                with(vec![
                    ("s2", idle(json!([on("x")]))),
                    ("s1", state("idle", None)),
                ]),
                &["on x"],
            ),
            (
                "nobody names it or lists anything: nothing is known to go on",
                with(vec![("s2", state("idle", None)), ("s1", idle(json!([])))]),
                &[],
            ),
            (
                "it is at work, and its agent says that nothing goes on",
                with(vec![("s1", idle(json!([])))]),
                &[],
            ),
            (
                "an agent that a started one started rests, its command listed",
                with(vec![
                    ("s2", exits("x")),
                    ("s2", names("s3", "running")),
                    ("s3", ran("y")),
                    ("s3", idle(json!([on("y")]))),
                    ("s2", idle(json!([agent("s3")]))),
                    ("s1", idle(json!([agent("s2")]))),
                ]),
                &["on y"],
            ),
            (
                "one that a started agent started rests, and neither says what goes on",
                with(vec![
                    ("s2", exits("x")),
                    ("s2", names("s3", "running")),
                    ("s3", ran("y")),
                    ("s3", state("idle", None)),
                    ("s2", state("idle", None)),
                    ("s1", idle(json!([agent("s2")]))),
                ]),
                &["on y"],
            ),
            (
                "its command exits: the one that was named knew that both rested",
                with(vec![
                    ("s2", exits("x")),
                    ("s2", names("s3", "running")),
                    ("s3", ran("y")),
                    ("s3", state("idle", None)),
                    ("s2", state("idle", None)),
                    ("s1", idle(json!([agent("s2")]))),
                    ("s3", exits("y")),
                ]),
                &["agent s2"],
            ),
            (
                "the one that started it rests first, and says nothing of it",
                with(vec![
                    ("s2", exits("x")),
                    ("s2", names("s3", "running")),
                    ("s3", ran("y")),
                    ("s2", state("idle", None)),
                    ("s1", idle(json!([agent("s2")]))),
                ]),
                &["agent s3"],
            ),
            (
                "lists that name each other tell of each session once",
                with(vec![
                    (
                        "s2",
                        state("running", Some(json!([agent("s1"), agent("s2"), on("x")]))),
                    ),
                    ("s1", idle(json!([agent("s2"), agent("s2"), agent("s1")]))),
                ]),
                &["agent s2", "on x"],
            ),
            (
                "one that was never told of is an agent all the same",
                vec![("s1", idle(json!([agent("s9")])))],
                &["an agent"],
            ),
        ];
        for (what, said, expected) in rows {
            let mut session = Session::new("s1");
            session.turn(1);
            for (by, update) in said {
                session.heard(&of(by, update));
            }
            assert_eq!(goes(&session), expected, "{what}");
        }
    }

    /// ⚠ A session that goes to work with no message sent has that going on
    /// beside its turns: by the protocol it is the session's own work, which
    /// no list names. Not while a turn goes on, whose work that is; nor once
    /// its agent is gone.
    #[test]
    fn a_session_at_work_in_no_turn_has_that_going_on() {
        let state = |says: &str| json!({ "sessionUpdate": "state_update", "state": says, "background": [] });
        let itself = |session: &Session| {
            let goes = session.background();
            goes.iter().any(|one| matches!(one, Goes::Itself))
        };
        let mut session = Session::new("s1");
        session.turn(1);
        session.state(&state("running"));
        assert!(!itself(&session));
        session.state(&state("idle"));
        session.rests();
        assert!(!itself(&session));
        session.state(&state("running"));
        assert!(itself(&session));
        session.state(&state("idle"));
        assert!(!itself(&session));
        // A state this program does not know is work all the same.
        session.state(&state("_compacting"));
        assert!(itself(&session));
        session.settle(Left::Gone);
        assert!(!itself(&session));
    }

    /// ⚠ What is said to go on beside the turns is not let go of as the next
    /// message is sent: a command that a started agent left running, of
    /// which that one says nothing, still goes on, and what it prints and
    /// that it ends is still told.
    #[test]
    fn what_goes_on_is_held_as_the_next_turn_begins() {
        let of = |session: &str, update: Value| json!({ "sessionId": session, "update": update });
        let state = |says: &str| json!({ "sessionUpdate": "state_update", "state": says });
        let goes = |session: &Session| -> Vec<String> {
            let name = |one: &Goes| match one {
                Goes::Call(.., call) => call.title.clone(),
                Goes::Agent(title) => title.clone(),
                Goes::Unknown | Goes::Itself => "something".to_owned(),
            };
            session.background().iter().map(name).collect()
        };
        let mut session = Session::new("s1");
        session.turn(1);
        session.heard(&of(
            "s1",
            json!({ "sessionUpdate": "subagent_update", "sessionId": "s2", "title": "Helper",
                "state": { "state": "running" } }),
        ));
        session.heard(&of(
            "s2",
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c", "title": "Serve",
                "status": "completed", "content": [{ "type": "terminal", "terminalId": "x" }] }),
        ));
        session.heard(&of("s2", state("idle")));
        let mut names = state("idle");
        names["background"] = json!([{ "type": "subagent", "sessionId": "s2" }]);
        session.heard(&of("s1", names));
        assert_eq!(goes(&session), ["Serve"]);
        session.rests();
        session.turn(2);
        assert_eq!(goes(&session), ["Serve"]);
        let prints = json!({ "sessionUpdate": "terminal_output_chunk", "terminalId": "x",
            "data": "YnllCg==" });
        let exits = json!({ "sessionUpdate": "terminal_update", "terminalId": "x",
            "exitStatus": { "exitCode": 0 } });
        let running = |heard: Vec<Happened>| -> Vec<bool> {
            let of = |one: &Happened| match &one.event {
                AgentEvent::ToolCall(told) => told.call.output().running,
                other => panic!("{other:?}"),
            };
            heard.iter().map(of).collect()
        };
        assert_eq!(running(session.heard(&of("s2", prints))), [true]);
        assert_eq!(running(session.heard(&of("s2", exits))), [false]);
        assert_eq!(goes(&session), ["Helper"]);
    }

    /// A call may have the id of one in an earlier turn, and has nothing that
    /// one held, where that was over. One that was not, or that the agent is
    /// still at work on, is the same one: it goes on.
    #[test]
    fn a_call_holds_nothing_of_one_in_an_earlier_turn() {
        let mut session = Session::new("s1");
        let of = |update: Value| json!({ "sessionId": "s1", "update": update });
        let more = of(
            json!({ "toolCallId": "c1", "sessionUpdate": "tool_call_content_chunk",
            "content": { "type": "content", "content": { "type": "text", "text": "x" } } }),
        );
        let ends = of(
            json!({ "toolCallId": "c1", "sessionUpdate": "tool_call_update",
            "status": "completed" }),
        );
        let runs = of(
            json!({ "toolCallId": "c1", "sessionUpdate": "tool_call_update",
            "status": "in_progress" }),
        );
        let asks = json!({ "sessionId": "s1", "subject": { "type": "tool_call",
            "toolCall": { "toolCallId": "c1" } } });
        // How much it shows, and the turn it is of.
        let holds = |session: &mut Session| {
            let heard = session.heard(&more);
            let [happened] = &heard[..] else {
                panic!("{heard:?}");
            };
            let AgentEvent::ToolCall(told) = &happened.event else {
                panic!("{heard:?}");
            };
            (told.call.content.len(), happened.turn)
        };
        session.turn(1);
        assert_eq!(holds(&mut session), (1, Some(1)));
        assert_eq!(holds(&mut session), (2, Some(1)));
        session.turn(2);
        assert_eq!(holds(&mut session), (3, Some(1)));
        // Over by now, it is let go of as the next turn begins. What comes of
        // it all the same is nothing: only a request begins another.
        session.heard(&ends);
        session.turn(3);
        assert_eq!(session.heard(&more), []);
        assert_eq!(session.heard(&ends), []);
        let asked = session.asked(json!(1), &asks).request;
        assert!(asked.call.content.is_empty());
        assert_eq!(session.answered("s1", &json!(1), Some(false)), None);
        assert_eq!(holds(&mut session), (1, Some(3)));
        // While its agent is still at work, it can be the same one.
        session.heard(&ends);
        session.state(&json!({ "state": "running" }));
        session.turn(4);
        assert_eq!(holds(&mut session), (2, Some(3)));
        // ⚠ One said to run is never left out, whatever had its id.
        session.state(&json!({ "state": "idle" }));
        session.turn(5);
        assert_eq!(session.heard(&more), []);
        assert_eq!(session.heard(&runs).len(), 1);
        assert_eq!(holds(&mut session), (1, Some(5)));
    }

    #[test]
    fn a_standalone_yes_matches_one_command_in_its_session_and_turn() {
        let mut session = Session::new("s1");
        session.turn(1);
        session.heard(&json!({ "sessionId": "s1", "update": {
            "sessionUpdate": "subagent_update", "sessionId": "s2", "state": "running" } }));
        let ask = |session: &mut Session, refuses| {
            session.asked(
                json!(1),
                &json!({"sessionId":"s1","subject":{
                "type":"command","command":"rm a","cwd":"/work"}}),
            );
            session.answered("s1", &json!(1), refuses);
        };
        let allowed = |session: &mut Session, id: &str, call: &str, command: &str, cwd: &str| {
            let events = session.heard(&json!({"sessionId":id,"update":{
                "sessionUpdate":"tool_call_update","toolCallId":call,"kind":"execute",
                "status":"completed","rawInput":{"command":command,"cwd":cwd}}}));
            let AgentEvent::ToolCall(told) = &events[0].event else {
                panic!("{events:?}")
            };
            told.call.allowed().is_some()
        };
        ask(&mut session, Some(false));
        assert!(!allowed(&mut session, "s2", "a", "rm a", "/work"));
        assert!(!allowed(&mut session, "s1", "b", "rm b", "/work"));
        assert!(!allowed(&mut session, "s1", "c", "rm a", "/elsewhere"));
        assert!(allowed(&mut session, "s1", "d", "rm a", "/work"));
        assert!(!allowed(&mut session, "s1", "e", "rm a", "/work"));
        ask(&mut session, Some(true));
        ask(&mut session, None);
        assert!(!allowed(&mut session, "s1", "f", "rm a", "/work"));
        ask(&mut session, Some(false));
        session.rests();
        assert!(!allowed(&mut session, "s1", "idle", "rm a", "/work"));
        ask(&mut session, Some(false));
        session.turn(2);
        assert!(!allowed(&mut session, "s1", "g", "rm a", "/work"));

        let begin = |session: &mut Session, id: &str| {
            session.heard(&json!({"sessionId":"s1","update":{
                "sessionUpdate":"tool_call_update","toolCallId":id,
                "kind":"execute","status":"in_progress"}}));
        };
        begin(&mut session, "before");
        ask(&mut session, Some(false));
        begin(&mut session, "after");
        assert!(!allowed(&mut session, "s1", "before", "rm a", "/work"));
        assert!(allowed(&mut session, "s1", "after", "rm a", "/work"));
        assert!(!allowed(&mut session, "s1", "again", "rm a", "/work"));
    }
}
