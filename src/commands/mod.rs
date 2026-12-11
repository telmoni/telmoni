//! Telmoni commands for working with coding agents and accessing optional server workspaces.

use anyhow::Result;

use crate::auth::storage::{CredentialsStore, SavedSession, SessionEnded};
use crate::client::session_refused;

/// `println!` for a command's output, through [`say`].
macro_rules! say {
    ($($arg:tt)*) => {
        $crate::commands::say(format_args!($($arg)*))
    };
}

pub mod agent;
pub mod chat;
pub mod check;
pub mod config_cmd;
pub mod eval;
pub mod login;
pub mod logout;
pub mod status;
pub mod workspaces;

/// `answer`, unless the platform refused `saved`: then that session has ended,
/// and its saved copy, which nothing revives, is deleted, unless another
/// command has saved a new one since.
pub fn or_session_ended<T>(
    answer: Result<T>,
    store: &CredentialsStore,
    saved: &SavedSession,
) -> Result<T> {
    match answer {
        Err(err) if session_refused(&err) => {
            if let Err(err) = store.clear_if_current(Some(saved)) {
                eprintln!("note: could not clean up the ended session's saved copy: {err}");
            }
            Err(SessionEnded {
                endpoint: saved.endpoint.clone(),
            }
            .into())
        }
        answer => answer,
    }
}

/// A line of a command's output on stdout. A reader that has gone, as `head`
/// does, ends it quietly, where `println!` would panic; any other failure,
/// a full disk say, is an error, since a script would read what was written.
pub(crate) fn say(line: std::fmt::Arguments<'_>) {
    use std::io::Write;
    if let Err(err) = writeln!(std::io::stdout().lock(), "{line}")
        && err.kind() != std::io::ErrorKind::BrokenPipe
    {
        eprintln!("writing the output failed: {err}");
        std::process::exit(1);
    }
}
