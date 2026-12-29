//! A session with an agent that speaks v1. Its answer to a message ends the
//! turn, so it says nothing else of its work.

use std::borrow::Cow;

use serde_json::{Value, json};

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
        .filter_map(|mode| {
            let id = text(mode, "id")?;
            Some(Choice {
                id: id.to_owned(),
                name: text(mode, "name").unwrap_or(id).to_owned(),
                about: text(mode, "description").map(str::to_owned),
            })
        })
        .collect();
    Some(Offer {
        current: text(state, "currentModeId")?.to_owned(),
        choices,
    })
}

pub(crate) struct Session {
    id: String,
}

impl Session {
    pub(crate) fn new(id: &str) -> Self {
        Self { id: id.to_owned() }
    }
}

impl acp::Session for Session {
    fn id(&self) -> &str {
        &self.id
    }

    /// What names no session is taken to be about this one.
    fn is_its(&self, params: &Value) -> bool {
        let session = params.get("sessionId");
        session.is_none_or(|session| session == &self.id)
    }

    fn is_of(&self, params: &Value) -> bool {
        self.is_its(params)
    }

    fn heard<'p>(&mut self, params: &'p Value) -> Option<Cow<'p, Value>> {
        let update = params.get("update").filter(|_| self.is_its(params));
        update.map(Cow::Borrowed)
    }

    fn asked(&mut self, params: &Value) -> (Value, Option<String>) {
        (params["toolCall"].clone(), None)
    }

    fn choosing(&self, option: &str, value: &str) -> Value {
        json!({ "sessionId": self.id, "configId": option, "value": value })
    }

    fn turn(&mut self) -> Option<Work> {
        None
    }

    fn state(&mut self, _update: &Value) -> Option<bool> {
        None
    }

    fn busy(&self) -> bool {
        false
    }
}
