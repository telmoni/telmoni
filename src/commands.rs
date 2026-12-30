//! What each command does. Results go to stdout; the rest to stderr.

pub mod agent;
pub mod chat;
pub mod search;
pub mod server;

use std::io::{self, Write as _};

use crate::server::api::Error;

type Done = Result<(), Error>;

/// A line of the result. A reader that stopped reading is no failure.
fn say(line: impl std::fmt::Display) -> Done {
    match writeln!(io::stdout(), "{line}") {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => {
            Err(Error::Other(format!("could not write the result: {error}")))
        }
        _ => Ok(()),
    }
}

/// A line for whoever runs this. ⚠ Where it cannot be shown, as with their
/// terminal gone, there is nobody left to tell: that ends nothing.
pub fn warn(line: impl std::fmt::Display) {
    let _ = writeln!(io::stderr(), "telmoni: {line}");
}

/// [`say`], for the commands that need no server.
fn tell(line: impl std::fmt::Display) -> anyhow::Result<()> {
    say(line).map_err(|why| anyhow::anyhow!("{why}"))
}
