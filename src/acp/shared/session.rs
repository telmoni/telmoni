//! A session with an agent, as the chat has it whichever version the agent
//! speaks.

use std::sync::Arc;

use serde_json::Value;

use super::call::Call;
use super::event::{Context, Permission};
use super::updates::Happened;
use super::version::Protocol;
use crate::acp::{v1, v2};

/// A session an agent has opened. ⚠ The chat has what is said there as events
/// alone, which are the same in every version: how one says it stays in that.
pub(crate) trait Session {
    /// The id its agent gave it.
    fn id(&self) -> &Arc<str>;

    /// Whether `params`, of a message of its agent's, are about it. ⚠ An
    /// agent can have others: what it says of them is not this chat's.
    fn is_its(&self, params: &Value) -> bool;

    /// Whether `params` are about it, or about the session of another agent
    /// that its agent started.
    fn is_of(&self, params: &Value) -> bool;

    /// What `params`, of an update of its agent's, tell of, there or in the
    /// session of an agent it started: nothing where that is none of this
    /// chat's, or no news.
    fn heard(&mut self, params: &Value) -> Vec<Happened>;

    /// Takes the request `id` to allow what `params` say.
    fn asked(&mut self, id: Value, params: &Value) -> Asked;

    /// The request `id` of `session`, which is this or of this, has ended: by
    /// an answer that `refuses` what it asked for or not, or by none. What
    /// there is to tell of the call it was about, where that is not to be made
    /// by now.
    fn answered(
        &mut self,
        session: &str,
        id: &Value,
        refuses: Option<bool>,
    ) -> Option<Vec<Happened>>;

    /// Gives up what is left unfinished, `left` being how that came, and what
    /// nothing says goes on.
    fn settle(&mut self, left: Left) -> Vec<Happened>;

    /// What its agent says goes on beside its turns, there and in the
    /// sessions of the agents it started.
    fn background(&self) -> Vec<Goes>;

    /// The parameters that choose `value` for its `option`.
    fn choosing(&self, option: &str, value: &str) -> Value;

    /// Goes on from `context`, what its agent said before it was opened again: an
    /// update can leave out what has not changed since.
    fn recalls(&mut self, context: Context);

    /// Begins the turn `number`, a message being sent: what is to be kept of
    /// its agent's work, where the answer to the message does not end the
    /// turn.
    fn turn(&mut self, number: usize) -> Option<v2::Work>;

    /// The turn is over: what begins from here on is part of none.
    fn rests(&mut self);

    /// Takes the word of its agent on whether it is at work: whether it has
    /// begun by that, or ended. The same said again is neither.
    fn state(&mut self, update: &Value) -> Option<bool>;

    /// Whether it is at work, where its agent says so.
    fn busy(&self) -> bool;
}

/// How what an agent has begun came to be left unfinished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Left {
    /// Its turn was stopped.
    Stopped,
    /// Its turn failed.
    Failed,
    /// The agent is gone, or nobody is there to hear it any more.
    Gone,
}

/// A request to allow something, and whose it is.
pub(crate) struct Asked {
    /// The session of the agent that asks.
    pub(crate) session: Arc<str>,
    /// The turn that the call it is about is part of.
    pub(crate) turn: Option<usize>,
    pub(crate) request: Permission,
    /// What there is to tell before it.
    pub(crate) before: Vec<Happened>,
}

/// One of the things that go on beside a session's turns.
pub(crate) enum Goes {
    /// A call, and the session it is of: its own, or that of an agent it
    /// started.
    Call(Arc<str>, Arc<Call>),
    /// An agent it started, by its name, or nothing.
    Agent(String),
    /// What its agent has told of in no other way.
    Unknown,
    /// Its own session is at work in no turn: on nothing that a message of
    /// the person's began.
    Itself,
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
