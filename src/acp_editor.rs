//! The commands and updates exchanged between an editor and its Telmoni chat.

use std::sync::Arc;

use anyhow::Result;
use futures::channel::oneshot;

use crate::acp::protocol;
pub use crate::acp::v1::editor::serve;

/// Work delivered in the order the editor sent it.
pub enum Command {
    Prompt(
        Vec<protocol::ContentBlock>,
        oneshot::Sender<Result<protocol::PromptResponse>>,
    ),
    SetOption(
        protocol::SetSessionConfigOptionRequest,
        oneshot::Sender<Result<Vec<protocol::SessionConfigOption>>>,
    ),
    Cancel,
}

impl std::fmt::Debug for Command {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Prompt(..) => "Prompt",
            Self::SetOption(..) => "SetOption",
            Self::Cancel => "Cancel",
        })
    }
}

/// What the editor sees while its request is still pending.
pub enum Output {
    Update(protocol::SessionUpdate),
    Withdrawn(u64),
    Permission(
        u64,
        protocol::RequestPermissionRequest,
        Box<dyn FnOnce(protocol::RequestPermissionResponse) + Send>,
    ),
}

pub type Notify = Arc<dyn Fn(Output) + Send + Sync>;
