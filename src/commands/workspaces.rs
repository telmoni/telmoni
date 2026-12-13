//! `telmoni workspaces`: the workspaces the signed-in person belongs to.

use anyhow::Result;

use crate::auth::storage::{CredentialsStore, NotSignedIn};
use crate::client::{self, Workspace};
use crate::commands::or_session_ended;
use crate::config::Config;
use crate::output::printable;
use crate::transport::Transport;

/// Executes `telmoni workspaces`, marking the one `config` chose.
pub async fn execute(
    transport: &impl Transport,
    store: &CredentialsStore,
    config: &Config,
) -> Result<()> {
    let saved = store.load().ok_or(NotSignedIn)?;
    let workspaces = or_session_ended(
        client::workspaces(transport, &saved.endpoint, &saved.token).await,
        store,
        &saved,
    )?;
    say!("{}", render(&workspaces, config.workspace.as_deref()));
    Ok(())
}

/// The ID distinguishes workspaces even when two have the same name.
#[must_use]
pub fn render(workspaces: &[Workspace], chosen: Option<&str>) -> String {
    if workspaces.is_empty() {
        return "No workspaces yet: create one in the console, or ask to be added to one."
            .to_owned();
    }
    workspaces
        .iter()
        .map(|workspace| {
            let mark = if chosen == Some(workspace.id.as_str()) {
                "*"
            } else {
                " "
            };
            printable(&format!("{mark} {}  {}", workspace.id, workspace.name))
        })
        .collect::<Vec<_>>()
        .join("\n")
}
