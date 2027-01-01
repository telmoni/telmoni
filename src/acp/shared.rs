//! What both versions of the protocol have: an agent's process and its
//! messages, agreeing on a version, asking an agent what it can do, what it
//! offers, its session, and what a chat is told happens there.

pub(super) mod ask;
pub(super) mod call;
pub mod event;
pub(super) mod message;
pub(super) mod offer;
pub(super) mod process;
pub(super) mod session;
pub(super) mod updates;
pub(super) mod version;
