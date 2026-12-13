//! A question put to an agent outside a chat: started, asked what it offers
//! and whether it is signed in, and stopped.

use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use tracing::debug;

use crate::acp::protocol::{self, ClientRequest};
use crate::acp::{Agent, Answer, Incoming, Modes, Offer, initialize, models, program, started};
use crate::transport::printable;

/// Whether an agent is signed in, as the agent says. ⚠ Only its state is
/// kept: the accounts beside it name the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    SignedIn,
    SignedOut,
    /// It needs none: a local model, say.
    NotNeeded,
    /// It did not say, or cannot tell: never taken as signed in.
    Unknown,
}

impl SignIn {
    /// What `state` says, of an `auth/status` answer or update, else what
    /// was known.
    fn or_said(self, state: Option<protocol::AuthState>) -> Self {
        match state {
            Some(protocol::AuthState::Authenticated) => Self::SignedIn,
            Some(protocol::AuthState::Unauthenticated) => Self::SignedOut,
            Some(protocol::AuthState::NotRequired) => Self::NotNeeded,
            _ => self,
        }
    }

    /// Whether a chat with the agent can start.
    pub fn ready(self) -> bool {
        matches!(self, Self::SignedIn | Self::NotNeeded)
    }
}

/// What an agent said of itself when asked, with no session opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub version: Option<String>,
    pub sign_in: SignIn,
    /// None when it does not say outside a session.
    pub models: Option<Offer>,
    pub modes: Option<Offer>,
}

/// How long an agent that is asked what it can do is given.
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    /// For all its answers together.
    pub answers: Duration,
    /// For its sign-in state to follow an answer of "unknown": an agent
    /// still finding out says so in a notification a moment later.
    pub sign_in: Duration,
}

/// The patience of the commands: the slowest agent tried took nine seconds
/// to begin.
pub const PATIENCE: Patience = Patience {
    answers: Duration::from_secs(30),
    sign_in: Duration::from_secs(3),
};

/// Starts the agent `command` in `cwd`, asks what it can do, and stops it:
/// its version, whether it is signed in, and the models and modes a session
/// there would start with. No session is opened and nothing reaches a model.
/// It is asked only what it says it answers; the rest stays unknown.
pub fn ask(
    command: &Path,
    args: &[String],
    cwd: &Path,
    watch: Option<&Path>,
    patience: Patience,
) -> Result<Said> {
    ask_program(program(command, args), cwd, watch, patience)
}

fn ask_program(
    command: Command,
    cwd: &Path,
    watch: Option<&Path>,
    patience: Patience,
) -> Result<Said> {
    let (sender, heard) = channel();
    let mut agent = Agent::launch(command, cwd, watch, move |message| {
        let _ = sender.send(message);
    })?;
    let said = asked(&mut agent, &heard, cwd, patience);
    agent.stop();
    said
}

/// [`ask`] for each of `agents`, a command and its arguments, all at once:
/// what each said, in their order.
pub fn ask_each<'a>(
    agents: impl IntoIterator<Item = (&'a Path, &'a [String])>,
    cwd: &Path,
    watch: Option<&Path>,
    patience: Patience,
) -> Vec<Result<Said>> {
    ask_programs(
        agents
            .into_iter()
            .map(|(command, args)| program(command, args)),
        cwd,
        watch,
        patience,
    )
}

pub(crate) fn ask_programs(
    agents: impl IntoIterator<Item = Command>,
    cwd: &Path,
    watch: Option<&Path>,
    patience: Patience,
) -> Vec<Result<Said>> {
    std::thread::scope(|scope| {
        let asking: Vec<_> = agents
            .into_iter()
            .map(|command| scope.spawn(move || ask_program(command, cwd, watch, patience)))
            .collect();
        asking
            .into_iter()
            .map(|asked| asked.join().unwrap_or_else(|_| Err(anyhow!(STOPPED))))
            .collect()
    })
}

/// Why an agent that kept quiet for `limit` gave no answer to `method`.
pub(crate) fn unanswered(method: &str, limit: Duration) -> anyhow::Error {
    anyhow!(
        "the agent did not answer {method} in {} seconds",
        limit.as_secs()
    )
}

/// Why an agent that went away could not be asked.
const STOPPED: &str = "the agent stopped before it answered";

fn asked(
    agent: &mut Agent,
    heard: &Receiver<Incoming>,
    cwd: &Path,
    patience: Patience,
) -> Result<Said> {
    let deadline = Instant::now() + patience.answers;
    let mut sign_in = SignIn::Unknown;
    let answer = |agent: &mut Agent, request: ClientRequest, sign_in: &mut SignIn| {
        let method = request.method().to_owned();
        let Ok(sent) = agent.request(request) else {
            bail!(STOPPED);
        };
        loop {
            match heard.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Incoming::Response { id, result }) if id == sent => return Ok(result),
                Ok(Incoming::SignIn(state)) => *sign_in = sign_in.or_said(Some(state)),
                Ok(Incoming::Closed) | Err(RecvTimeoutError::Disconnected) => bail!(STOPPED),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    return Err(unanswered(&method, patience.answers));
                }
            }
        }
    };
    let started = answer(agent, initialize(), &mut sign_in)?.map_err(|refusal| {
        anyhow!(
            "the agent refused initialize: {}",
            printable(&refusal.message)
        )
    })?;
    let started = self::started(started)?;
    let capabilities = &started.agent_capabilities;
    let says_sign_in = capabilities.auth.status.is_some();
    let auth_status = ClientRequest::AuthStatusRequest(protocol::AuthStatusRequest::new());
    if says_sign_in && let Ok(Answer::SignIn(state)) = answer(agent, auth_status, &mut sign_in)? {
        sign_in = sign_in.or_said(Some(state));
    }
    let (mut models_said, mut modes_said) = (None, None);
    // A folder whose name is no text cannot be named to an agent.
    if cwd.to_str().is_some() && capabilities.session_capabilities.options.is_some() {
        let options =
            ClientRequest::SessionOptionsRequest(protocol::SessionOptionsRequest::new(cwd));
        match answer(agent, options, &mut sign_in)? {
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
    if says_sign_in && sign_in == SignIn::Unknown {
        let until = (Instant::now() + patience.sign_in).min(deadline);
        while sign_in == SignIn::Unknown {
            match heard.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Incoming::SignIn(state)) => sign_in = sign_in.or_said(Some(state)),
                Ok(Incoming::Closed) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }
    Ok(Said {
        version: started.agent_info.map(|info| info.version),
        sign_in,
        models: models_said,
        modes: modes_said,
    })
}
