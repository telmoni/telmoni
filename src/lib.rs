//! One conversation shared by the coding agents on this computer, and the
//! screen that can show it. A front end sends [`chat::Event`]s and can receive [`acp::AgentEvent`]s
//! as the chat runs with [`chat::run_with_events`].

use std::path::Path;

pub mod acp;
pub mod agents;
pub mod chat;
mod danger;
pub mod keeper;
mod snapshots;
pub mod text;
pub mod tui;

/// Makes `dir`, with what is missing above it, a folder that only its owner
/// can open. ⚠ Chats, their files, the settings and the sign-ins are each
/// kept in one made here: made any other way, a folder could show them to
/// everyone on the computer. One that is there already is left as it is.
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut made = std::fs::DirBuilder::new();
    made.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut made, 0o700);
    made.create(dir)
}
