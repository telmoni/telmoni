//! An agent that one of the chat's has started: what it does is drawn as that
//! one's work.

use serde_json::{Value, json};

use super::calls::Calls;
use crate::acp::text;

/// An agent that one of the chat's has started, in a session of its own.
#[derive(Default)]
pub(super) struct Started {
    /// The name it was given, if any.
    pub(super) title: String,
    pub(super) busy: bool,
    pub(super) calls: Calls,
}

impl Started {
    /// Takes `said`, the state of its `session`. Where it has begun or ended
    /// something by that, the word of it as v1 has it: of a call.
    pub(super) fn state(&mut self, session: &str, said: &Value) -> Option<Value> {
        let was = self.busy;
        self.busy = match text(said, "state")? {
            "idle" => false,
            // Its agent no longer knows: nothing has begun or ended by that.
            "unknown" => was,
            _ => true,
        };
        let mut call = match (was, self.busy) {
            (false, true) => {
                let title = Some(self.title.as_str()).filter(|title| !title.is_empty());
                json!({ "sessionUpdate": "tool_call", "status": "in_progress",
                    "title": title.unwrap_or("an agent it started") })
            }
            (true, false) => {
                let status = match text(said, "stopReason") {
                    Some("error") => "failed",
                    Some("cancelled") => "cancelled",
                    _ => "completed",
                };
                json!({ "sessionUpdate": "tool_call_update", "status": status })
            }
            _ => return None,
        };
        // No call has this id: each of its own has more behind it.
        call["toolCallId"] = json!(format!("{session}/"));
        Some(call)
    }
}

/// `call`, of the agent in `session`, under an id no other agent's has: each
/// numbers its own.
pub(super) fn within(session: &str, mut call: Value) -> Value {
    let id = text(&call, "toolCallId").map(|id| format!("{session}/{id}"));
    if let Some(id) = id {
        call["toolCallId"] = json!(id);
    }
    call
}
