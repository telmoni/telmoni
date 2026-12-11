//! Signs users in to a Telmoni server for workspace access and saves their session locally.

pub mod device;
pub mod storage;

pub use storage::{CredentialsStore, NotSignedIn, SavedSession, SessionEnded};
