//! A session with an agent that speaks v1. Its answer to a message ends the
//! turn, so it says nothing else of its work.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::acp::shared::call::{How, Part, Said, is_whole};
use crate::acp::shared::event::{Context, Permission};
use crate::acp::shared::session::{Asked, Goes, Left};
use crate::acp::shared::updates::{Happened, Told};
use crate::acp::{self, Choice, Offer, Work, text};

/// The key an option of a session has its id under.
pub(crate) const OPTION_ID: &str = "id";

/// An agent tells of its commands only in an update, after that answer.
pub(crate) const OPENS_WHOLE: bool = false;

/// Beside its options, which the protocol came to have later.
pub(crate) const HAS_MODE: bool = true;

/// By the protocol nothing is kept of a message that was refused.
pub(crate) const KEEPS_REFUSED: bool = false;

/// The modes in `said`, an agent's answer that opened a session or tells what
/// one would start with, where they are the session's own.
pub(crate) fn modes(said: &Value) -> Option<Offer> {
    let state = said.get("modes")?;
    let choices = state
        .get("availableModes")?
        .as_array()?
        .iter()
        .filter_map(|mode| Choice::read(mode, "id"))
        .collect();
    Offer::new(text(state, "currentModeId")?, choices)
}

pub(crate) struct Session {
    told: Told,
}

impl Session {
    pub(crate) fn new(id: &str) -> Self {
        Self {
            told: Told::new(id),
        }
    }
}

/// What `call` says of a tool call. ⚠ What is null was not said.
fn said(call: &Value) -> Said {
    let parts = |part: &Value| Part::read(part).into_iter().collect();
    Said::read(call, false, parts, is_whole)
}

impl acp::Session for Session {
    fn id(&self) -> &Arc<str> {
        self.told.session()
    }

    /// What names no session is taken to be about this one.
    fn is_its(&self, params: &Value) -> bool {
        let session = params.get("sessionId");
        session.is_none_or(|session| *session == **self.id())
    }

    fn is_of(&self, params: &Value) -> bool {
        self.is_its(params)
    }

    fn heard(&mut self, params: &Value) -> Vec<Happened> {
        let Some(update) = params.get("update").filter(|_| self.is_its(params)) else {
            return Vec::new();
        };
        let how = match text(update, "sessionUpdate") {
            Some("tool_call") => How::Announced,
            Some("tool_call_update") => How::Reported,
            _ => return self.told.read(update),
        };
        // Nothing could be told again of one that has no id.
        let Some(id) = text(update, "toolCallId") else {
            return Vec::new();
        };
        self.told.call(id, how, said(update), |_| false)
    }

    fn asked(&mut self, id: Value, params: &Value) -> Asked {
        let request = Permission::read(id, params, None);
        let call = &params["toolCall"];
        let of = text(call, "toolCallId");
        self.told
            .asked(request, of, true, said(call), Said::default())
    }

    fn answered(
        &mut self,
        _session: &str,
        id: &Value,
        refuses: Option<bool>,
    ) -> Option<Vec<Happened>> {
        self.told.answered(id, refuses)
    }

    /// Its answer that a turn failed is all it says of that.
    fn settle(&mut self, left: Left) -> Vec<Happened> {
        match left {
            Left::Gone => self.told.ends(),
            Left::Stopped | Left::Failed => self.told.settle(false, |_| false),
        }
    }

    /// It has no way to say.
    fn background(&self) -> Vec<Goes> {
        Vec::new()
    }

    fn choosing(&self, option: &str, value: &str) -> Value {
        json!({ "sessionId": **self.id(), "configId": option, "value": value })
    }

    fn turn(&mut self, number: usize) -> Option<Work> {
        self.told.lets_go(|_| false);
        self.told.turn = Some(number);
        None
    }

    fn recalls(&mut self, context: Context) {
        self.told.recalls(context);
    }

    fn rests(&mut self) {
        self.told.turn = None;
    }

    fn state(&mut self, _update: &Value) -> Option<bool> {
        None
    }

    fn busy(&self) -> bool {
        false
    }
}
