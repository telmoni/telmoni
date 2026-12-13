//! The chat and agent list use the same choices and sign-in state for either ACP version.

use crate::acp::protocol::AuthState;

/// Whether an agent is signed in, as the agent says. ⚠ Only its state is
/// kept: the accounts beside it name the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    SignedIn,
    SignedOut,
    /// It needs none: a local model, say.
    NotNeeded,
    /// It did not say, or cannot tell: never taken as signed in.
    Unknown,
}

impl SignIn {
    /// Whether a chat with the agent can start.
    pub fn ready(self) -> bool {
        matches!(self, Self::SignedIn | Self::NotNeeded)
    }

    /// A state the agent does not name keeps the one already known.
    pub(in crate::acp) fn or_said(self, state: AuthState) -> Self {
        match state {
            AuthState::Authenticated => Self::SignedIn,
            AuthState::Unauthenticated => Self::SignedOut,
            AuthState::NotRequired => Self::NotNeeded,
            _ => self,
        }
    }
}

/// What an agent said of itself when asked, with no session opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub version: Option<String>,
    pub sign_in: SignIn,
    /// None when it does not say outside a session.
    pub models: Option<Offer>,
    pub modes: Option<Offer>,
}

/// One of the things an agent offers a choice among: a model, or a mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub name: String,
    /// What the agent says it is, when it says.
    pub about: Option<String>,
}

/// What an agent offers one choice among, and which is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub current: String,
    pub choices: Vec<Choice>,
}

impl Offer {
    /// The name of the choice `id`, else the id itself.
    pub fn name<'a>(&'a self, id: &'a str) -> &'a str {
        self.choices
            .iter()
            .find(|choice| choice.id == id)
            .map_or(id, |choice| choice.name.as_str())
    }

    /// The name of the current choice.
    pub fn current_name(&self) -> &str {
        self.name(&self.current)
    }
}

/// The available modes and the option used to change them, when one is offered.
pub(crate) struct Modes {
    pub(crate) option: Option<String>,
    pub(crate) offer: Offer,
}
