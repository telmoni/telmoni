//! Both versions report capabilities in the SDK's v1 representation.

use std::path::Path;

use anyhow::{Result, anyhow};
use tracing::debug;

use super::protocol::{self, ClientRequest};
use super::requests::initialize;
use crate::acp::{Answer, Modes, RpcError, Said, SignIn, models};
use crate::output::printable;

/// The probe waits for sign-in updates only when the agent advertised auth/status.
pub(in crate::acp) fn questions(
    cwd: &Path,
    mut answer: impl FnMut(ClientRequest, &mut SignIn) -> Result<Result<Answer, RpcError>>,
) -> Result<(Said, bool)> {
    let mut sign_in = SignIn::Unknown;
    let reply = answer(initialize(), &mut sign_in)?.map_err(|refusal| {
        anyhow!(
            "the agent refused initialize: {}",
            printable(&refusal.message)
        )
    })?;
    let started = super::requests::started(reply)?;
    let capabilities = &started.agent_capabilities;
    let says_sign_in = capabilities.auth.status.is_some();
    let auth_status = ClientRequest::AuthStatusRequest(protocol::AuthStatusRequest::new());
    if says_sign_in && let Ok(Answer::SignIn(state)) = answer(auth_status, &mut sign_in)? {
        sign_in = sign_in.or_said(state);
    }
    let (mut models_said, mut modes_said) = (None, None);
    // A folder whose name is no text cannot be named to an agent.
    if cwd.to_str().is_some() && capabilities.session_capabilities.options.is_some() {
        let options =
            ClientRequest::SessionOptionsRequest(protocol::SessionOptionsRequest::new(cwd));
        match answer(options, &mut sign_in)? {
            Ok(Answer::Offers(offers)) => {
                models_said = offers
                    .config_options
                    .as_deref()
                    .and_then(models)
                    .map(|(_, offer)| offer);
                modes_said =
                    Modes::offered(offers.config_options.as_deref(), offers.modes.as_ref())
                        .map(|modes| modes.offer);
            }
            Ok(_) => {}
            Err(refusal) if refusal.wants_sign_in() => sign_in = SignIn::SignedOut,
            Err(refusal) => debug!(code = refusal.code, "session/options refused"),
        }
    }
    Ok((
        Said {
            version: started.agent_info.map(|info| info.version),
            sign_in,
            models: models_said,
            modes: modes_said,
        },
        says_sign_in,
    ))
}
