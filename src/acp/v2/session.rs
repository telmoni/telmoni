//! A session with an agent that speaks v2, and those of the agents it starts.

use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::{Value, json};

use super::calls::Calls;
use super::started::{Started, within};
use super::turn::Work;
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
    id: String,
    /// Whether it is at work, as its agent last said. ⚠ Kept from one turn to
    /// the next: it may work on something of its own in between.
    busy: bool,
    /// What its agent has told of its tool calls since its last message.
    calls: Calls,
    /// The agents that its agent started and what they did, each by its
    /// session.
    started: HashMap<String, Started>,
}

impl Session {
    pub(crate) fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            busy: false,
            calls: Calls::default(),
            started: HashMap::new(),
        }
    }
}

impl acp::Session for Session {
    fn id(&self) -> &str {
        &self.id
    }

    fn is_its(&self, params: &Value) -> bool {
        text(params, "sessionId") == Some(&self.id)
    }

    fn is_of(&self, params: &Value) -> bool {
        let started = |session| self.started.contains_key(session);
        self.is_its(params) || text(params, "sessionId").is_some_and(started)
    }

    /// ⚠ Another agent that its agent started talks to that one, not to the
    /// person: what it says, offers or is at is left out.
    fn heard<'p>(&mut self, params: &'p Value) -> Option<Cow<'p, Value>> {
        let (session, update) = (text(params, "sessionId")?, params.get("update")?);
        if session != self.id && !self.started.contains_key(session) {
            return None;
        }
        let kind = text(update, "sessionUpdate").unwrap_or_default();
        if kind == "subagent_update" {
            let id = text(update, "sessionId").filter(|id| *id != self.id)?;
            let child = self.started.entry(id.to_owned()).or_default();
            if let Some(title) = update.get("title") {
                child.title = title.as_str().unwrap_or_default().trim().to_owned();
            }
            return child.state(id, update.get("state")?).map(Cow::Owned);
        }
        let Some(child) = self.started.get_mut(session) else {
            return self.calls.read(update);
        };
        match kind {
            "state_update" => child.state(session, update).map(Cow::Owned),
            "token_usage" => Some(Cow::Borrowed(update)),
            "tool_call_update"
            | "tool_call_content_chunk"
            | "terminal_update"
            | "terminal_output_chunk" => {
                let read = child.calls.read(update)?.into_owned();
                Some(Cow::Owned(within(session, read)))
            }
            _ => None,
        }
    }

    fn asked(&mut self, params: &Value) -> (Value, Option<String>) {
        let session = text(params, "sessionId").unwrap_or_default();
        match self.started.get_mut(session) {
            Some(child) => {
                let call = within(session, child.calls.asked(params));
                (call, Some(child.title.clone()))
            }
            None => (self.calls.asked(params), None),
        }
    }

    fn choosing(&self, option: &str, value: &str) -> Value {
        json!({ "sessionId": self.id, "configId": option, "type": "id", "value": value })
    }

    /// Lets go of the calls it told of, unless it is still at work, and of
    /// those of each agent it started that is not.
    fn turn(&mut self) -> Option<Work> {
        if !self.busy {
            self.calls = Calls::default();
            for child in self.started.values_mut().filter(|child| !child.busy) {
                child.calls = Calls::default();
            }
        }
        Some(Work::new(self.busy))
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

    /// What names another session, or none, is not of this one, until its
    /// agent tells that it started the agent there.
    #[test]
    fn a_session_is_its_own_and_those_its_agent_started() {
        let says = |session: Value| json!({ "sessionId": session, "update": { "sessionUpdate": "token_usage" } });
        let (own, other) = (says(json!("s1")), says(json!("s2")));
        let mut session = Session::new("s1");
        for not_its in [&other, &says(Value::Null), &says(json!(1))] {
            assert!(!session.is_its(not_its), "{not_its}");
            assert!(!session.is_of(not_its), "{not_its}");
            assert_eq!(session.heard(not_its), None, "{not_its}");
        }
        session.heard(&json!({ "sessionId": "s1", "update": {
            "sessionUpdate": "subagent_update", "sessionId": "s2", "state": "running" } }));
        assert!(session.is_of(&other) && !session.is_its(&other));
        assert!(session.is_of(&own) && session.is_its(&own));
        for its in [own, other] {
            assert!(session.heard(&its).is_some(), "{its}");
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

    /// A call may have the id of one in an earlier turn, and has nothing that
    /// one held. While the agent is still at work, it can be the same one.
    #[test]
    fn a_call_holds_nothing_of_one_in_an_earlier_turn() {
        let mut session = Session::new("s1");
        let more = json!({ "sessionId": "s1", "update": { "toolCallId": "c1",
            "sessionUpdate": "tool_call_content_chunk", "content": { "type": "content" } } });
        let holds = |session: &mut Session| {
            let call = session.heard(&more).unwrap();
            call["content"].as_array().unwrap().len()
        };
        assert_eq!([holds(&mut session), holds(&mut session)], [1, 2]);
        session.turn();
        assert_eq!(holds(&mut session), 1);
        session.state(&json!({ "state": "running" }));
        session.turn();
        assert_eq!(holds(&mut session), 2);
    }
}
