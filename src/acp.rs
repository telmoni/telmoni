//! The Agent Client Protocol from the client's side: one agent started as a
//! child process, JSON-RPC over its input and output, a message a line.
//!
//! `v1` and `v2` each hold what is that version's own, by the same names, and
//! `shared` what they have in common. Only `shared` picks between the two, by
//! the version agreed with an agent: nothing outside has to tell them apart.
//!
//! ⚠ What an agent sends can name the account it is signed in to, so nothing
//! here logs a message's contents: a method's name, never its parameters.

mod shared;
mod v1;
mod v2;

pub use shared::ask::{CheckError, PATIENCE, Patience, Said, SignIn, ask, ask_each};
pub use shared::event::{self, AgentEvent};
pub use shared::message::{AUTH_REQUIRED, Incoming, NOT_FOUND, RpcError, probe_problem};
pub use shared::offer::{Choice, Offer};
pub use shared::process::Process;
pub use shared::version::{Capabilities, NO_SESSIONS, Offered, Protocol};

pub(crate) use shared::ask::GLANCE;
pub(crate) use shared::message::{TO_SIGN_IN, refused, text, unanswered};
pub(crate) use shared::session::{Goes, Left, Session};
pub(crate) use shared::told::Happened;
pub(crate) use shared::version::{Initialized, Reopens, initialize};
pub(crate) use v2::{Work, went_to_work};
