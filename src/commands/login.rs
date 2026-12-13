//! `telmoni login`: signs a person in from the terminal.

use std::future::Future;
use std::time::Duration;

use anyhow::{Result, anyhow};
use clap::Args;

use crate::auth::device;
use crate::auth::storage::{CredentialsStore, SavedSession, SessionEnded};
use crate::client;
use crate::commands::or_session_ended;
use crate::config::{Config, resolve_endpoint_or_saved};
use crate::output::printable;
use crate::transport::{Transport, loggable_url};

/// Arguments for `telmoni login`.
#[derive(Debug, Args)]
pub struct LoginArgs {
    /// Deployment base URL without credentials, query or fragment.
    /// Required unless TELMONI_ENDPOINT, config or a saved login supplies it.
    #[arg(long, env = "TELMONI_ENDPOINT", hide_env_values = true)]
    pub endpoint: Option<String>,
}

/// Executes `telmoni login`: the device flow, `sleep` between polls, then the
/// session saved in place of any before it. `endpoint_env` is
/// `TELMONI_ENDPOINT` as `main` read it; `offer_browser` is given the
/// sign-in page's address, when it is on the endpoint's own site, to offer
/// the person opening it (`main` does, at a terminal).
pub async fn execute<S, F>(
    args: LoginArgs,
    transport: &impl Transport,
    store: &CredentialsStore,
    config: &Config,
    endpoint_env: Option<String>,
    sleep: S,
    offer_browser: impl FnOnce(&str),
) -> Result<()>
where
    S: Fn(Duration) -> F,
    F: Future<Output = ()>,
{
    let saved_endpoint = store.load().map(|saved| saved.endpoint);
    let endpoint = resolve_endpoint_or_saved(
        args.endpoint.as_deref(),
        endpoint_env.as_deref(),
        config,
        saved_endpoint.as_deref(),
    )?;
    let token = device::sign_in(transport, &endpoint, sleep, |start| {
        // Guidance for the person, not the command's output.
        eprintln!("{}", prompt(start));
        if let Some(address) = own_page(&endpoint, &start.verification_uri) {
            offer_browser(&address);
        }
        eprintln!("Waiting for you to confirm it…");
    })
    .await?;
    let saved = SavedSession::new(endpoint, token.access_token);
    let previous = match store.replace(&saved) {
        Ok(previous) => previous,
        Err(err) => {
            // Unsaved, the new session would stay valid with nobody holding it.
            // The reason first, in the one line `main` prints.
            return Err(
                match client::sign_out(transport, &saved.endpoint, &saved.token).await {
                    Ok(()) => {
                        anyhow!("{err}; the new session was ended, since it could not be saved")
                    }
                    Err(ending) => anyhow!(
                        "{err}; the new session could not be ended either ({ending}): sign it out on \
                     {}'s Privacy page",
                        loggable_url(&saved.endpoint)
                    ),
                },
            );
        }
    };
    // A replaced session would still sign in until it expires.
    if let Some(previous) = previous
        && (previous.token != saved.token || previous.endpoint != saved.endpoint)
        && let Err(err) = client::sign_out(transport, &previous.endpoint, &previous.token).await
    {
        eprintln!(
            "note: the session this replaces, at {}, could not be ended ({err}); sign it out \
             on that deployment's Privacy page",
            loggable_url(&previous.endpoint)
        );
    }
    let person = client::me(transport, &saved.endpoint, &saved.token).await;
    match or_session_ended(person, store, &saved) {
        Ok(person) => say!("Signed in as {}", person.label()),
        // Signed out at once, as by Privacy's sign-out of the others.
        Err(err) if err.is::<SessionEnded>() => return Err(err),
        Err(err) => {
            say!("Signed in");
            eprintln!("note: who is signed in could not be read ({err})");
        }
    }
    say!("Endpoint: {}", loggable_url(&saved.endpoint));
    Ok(())
}

/// What the person is told to do. ⚠ The platform's words, so no control
/// character reaches the terminal; and the code apart from the address:
/// typing it makes the person read it off this terminal, which a link someone
/// else sent them, code filled in, would skip.
#[must_use]
pub fn prompt(start: &client::DeviceStart) -> String {
    format!(
        "To sign in, open {} and enter the code {}.",
        printable(&start.verification_uri),
        printable(&start.user_code)
    )
}

/// The plain device page is offered only on the endpoint's own origin.
#[must_use]
pub fn own_page(endpoint: &str, address: &str) -> Option<String> {
    let endpoint = reqwest::Url::parse(endpoint).ok()?;
    let address = client::plain_device_page(address)?;
    (endpoint.origin() == address.origin()).then(|| address.to_string())
}
