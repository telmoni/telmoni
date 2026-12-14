//! `telmoni status` and `telmoni whoami` commands.

use anyhow::Result;
use clap::Args;
use serde_json::json;

use crate::auth::storage::{CredentialsStore, NotSignedIn};
use crate::client::{self, Person};
use crate::commands::or_session_ended;
use crate::config::{Config, named_endpoint};
use crate::output::printable;
use crate::transport::{Transport, loggable_url};

/// Arguments for `telmoni status` and `telmoni whoami`.
#[derive(Debug, Args)]
pub struct StatusArgs {
    /// Format output as machine-readable JSON.
    #[arg(long)]
    pub json: bool,
}

/// Executes `status` / `whoami`: asks the platform who the saved session is.
/// `endpoint_env` is `TELMONI_ENDPOINT` as `main` read it.
pub async fn execute(
    args: StatusArgs,
    transport: &impl Transport,
    store: &CredentialsStore,
    config: &Config,
    endpoint_env: Option<String>,
) -> Result<()> {
    let Some(saved) = store.load() else {
        // A script that asked for JSON reads stdout as JSON: it gets that or
        // nothing, and the refusal on stderr. The default is never named:
        // signed out with nothing set, stdout is empty.
        if !args.json
            && let Ok(Some(endpoint)) = named_endpoint(None, endpoint_env.as_deref(), config, None)
        {
            say!("Endpoint: {}", loggable_url(&endpoint));
        }
        return Err(NotSignedIn.into());
    };
    let person = or_session_ended(
        client::me(transport, &saved.endpoint, &saved.token).await,
        store,
        &saved,
    )?;
    let workspace = config.workspace.as_deref();
    say!("{}", render(args.json, &person, &saved.endpoint, workspace));
    Ok(())
}

/// What `status` prints for `person`, signed in at `endpoint`, with `workspace`
/// chosen: text, or with `json` one object.
pub fn render(json: bool, person: &Person, endpoint: &str, workspace: Option<&str>) -> String {
    // A hand-edited configuration can contain control characters.
    let workspace = workspace.map(printable);
    if json {
        // JSON escapes the controls below a space and nothing else.
        let shown = |text: Option<&str>| text.map(printable);
        let out = json!({
            "person": {
                "id": printable(&person.id),
                "email": shown(person.email.as_deref()),
                "name": shown(person.name.as_deref()),
                "displayName": shown(person.display_name.as_deref()),
            },
            "endpoint": loggable_url(endpoint),
            "workspace": workspace,
            "expiresIn": person.expires_in,
        });
        return format!("{out:#}");
    }
    // As the console words a deadline: hours begun, then days to the nearest.
    let hours = person.expires_in.max(0).unsigned_abs().div_ceil(3600);
    let ends = match hours {
        48.. => format!("in {} days", (hours + 12) / 24),
        2.. => format!("in {hours} hours"),
        _ => "within the hour".to_owned(),
    };
    [
        format!("Signed in as {}", person.label()),
        format!("Endpoint: {}", loggable_url(endpoint)),
        match workspace {
            Some(workspace) => format!("Workspace: {workspace}"),
            None => "Workspace: none chosen; telmoni workspaces lists yours".to_owned(),
        },
        format!("Session: ends {ends}"),
    ]
    .join("\n")
}
