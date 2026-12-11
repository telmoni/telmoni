//! `telmoni logout`: ends the session, on the platform and here.

use anyhow::{Result, bail};

use crate::auth::storage::CredentialsStore;
use crate::client;
use crate::transport::Transport;

/// A platform failure still calls for local cleanup of the login used for the request.
pub async fn execute(transport: &impl Transport, store: &CredentialsStore) -> Result<()> {
    let Some(saved) = store.load() else {
        // An unreadable copy may be a session the platform still honours.
        if store.clear_if_current(None)? {
            eprintln!(
                "note: a saved login that could not be read was removed; if its session is \
                 still on your Privacy page, sign it out there"
            );
        }
        say!("Not signed in");
        return Ok(());
    };
    let ended = client::sign_out(transport, &saved.endpoint, &saved.token).await;
    if let Err(cleanup) = store.clear_if_current(Some(&saved)) {
        return Err(match ended {
            Ok(()) => anyhow::anyhow!(
                "the platform ended the session used for this request. Local cleanup failed: {cleanup}"
            ),
            Err(remote) => anyhow::anyhow!(
                "the platform did not confirm sign-out ({remote}). Sign the session used for this request out on the Privacy page. Local cleanup failed: {cleanup}"
            ),
        });
    }
    if let Err(err) = ended {
        bail!(
            "signed out here, but the platform did not end the session ({err}): sign it out on \
             the Privacy page"
        );
    }
    say!("Signed out");
    Ok(())
}
