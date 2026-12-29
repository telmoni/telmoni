//! A session with an agent, as the chat has it whichever version the agent
//! speaks.

use std::borrow::Cow;

use serde_json::Value;

use super::version::Protocol;
use crate::acp::{v1, v2};

/// A session an agent has opened. ⚠ The chat draws, records and asks about
/// what is said there in v1's shape: another version puts its own in that.
pub(crate) trait Session {
    /// The id its agent gave it.
    fn id(&self) -> &str;

    /// Whether `params`, of a message of its agent's, are about it. ⚠ An
    /// agent can have others: what it says of them is not this chat's.
    fn is_its(&self, params: &Value) -> bool;

    /// Whether `params` are about it, or about the session of another agent
    /// that its agent started.
    fn is_of(&self, params: &Value) -> bool;

    /// What `params`, of an update of its agent's, say; none where that is
    /// nothing for this chat.
    fn heard<'p>(&mut self, params: &'p Value) -> Option<Cow<'p, Value>>;

    /// What `params`, of a request to allow something, are about, as a tool
    /// call; and who asks, where that is another agent that its agent started.
    fn asked(&mut self, params: &Value) -> (Value, Option<String>);

    /// The parameters that choose `value` for its `option`.
    fn choosing(&self, option: &str, value: &str) -> Value;

    /// Begins a turn, a message being sent: what is to be kept of its agent's
    /// work, where the answer to the message does not end the turn.
    fn turn(&mut self) -> Option<v2::Work>;

    /// Takes the word of its agent on whether it is at work: whether it has
    /// begun by that, or ended. The same said again is neither.
    fn state(&mut self, update: &Value) -> Option<bool>;

    /// Whether it is at work, where its agent says so.
    fn busy(&self) -> bool;
}

impl Protocol {
    /// The session `id`, which an agent that speaks this has opened.
    pub(crate) fn session(self, id: &str) -> Box<dyn Session> {
        match self {
            Self::V1 => Box::new(v1::Session::new(id)),
            Self::V2 => Box::new(v2::Session::new(id)),
        }
    }

    /// Whether the answer that opens a session holds its commands and options
    /// whole: what was said of them before it is then out of date.
    pub(crate) fn opens_whole(self) -> bool {
        match self {
            Self::V1 => v1::OPENS_WHOLE,
            Self::V2 => v2::OPENS_WHOLE,
        }
    }

    /// Whether a session has a mode apart from its options, and says so when
    /// that changes.
    pub(crate) fn has_mode(self) -> bool {
        match self {
            Self::V1 => v1::HAS_MODE,
            Self::V2 => v2::HAS_MODE,
        }
    }

    /// Whether a session keeps a message that its agent refused.
    pub(crate) fn keeps_refused(self) -> bool {
        match self {
            Self::V1 => v1::KEEPS_REFUSED,
            Self::V2 => v2::KEEPS_REFUSED,
        }
    }
}
