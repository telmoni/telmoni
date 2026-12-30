//! Asking an agent what it can do, with no session opened and nothing sent to
//! a model.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use super::message::{
    AUTH_REQUIRED, Incoming, METHOD_NOT_FOUND, RpcError, refusal_summary, text, unanswered,
};
use super::offer::Offer;
use super::process::Process;
use super::version::{Capabilities, NO_SESSIONS, Offered, Protocol, initialize};
use crate::text::printable;

/// Whether an agent is signed in, as the agent says. ⚠ Only its state is
/// read: the accounts beside it name the person.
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
    /// The state in `status`, an `auth/status` answer or update.
    fn said(status: &Value) -> Self {
        match text(status, "state") {
            Some("authenticated") => Self::SignedIn,
            Some("unauthenticated") => Self::SignedOut,
            Some("not_required") => Self::NotNeeded,
            _ => Self::Unknown,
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
    pub protocol: Protocol,
    pub capabilities: Capabilities,
    /// The agent's release, independent of the negotiated ACP version.
    pub version: Option<String>,
    pub sign_in: SignIn,
    /// Why a check failed, without the agent's potentially private error text.
    pub sign_in_error: Option<CheckError>,
    pub options_error: Option<CheckError>,
    /// What it says of how to sign in, unless it says it is. Display text,
    /// never a command to run.
    pub sign_in_with: Option<String>,
    /// None when it does not say outside a session.
    pub models: Option<Offer>,
    pub modes: Option<Offer>,
}

/// What went wrong checking a feature that the agent advertised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckError {
    Unsupported,
    Failed(Option<i64>),
    SignInRequired,
    TimedOut(Duration),
    NotSent,
    InvalidDirectory,
}

impl CheckError {
    /// A check and a live change can be refused for the same reasons.
    pub(crate) fn refused(refusal: &RpcError) -> Self {
        match refusal.code {
            METHOD_NOT_FOUND => Self::Unsupported,
            AUTH_REQUIRED => Self::SignInRequired,
            code => Self::Failed(code),
        }
    }

    fn reason(self, method: &str, folder: Option<&str>) -> String {
        match self {
            Self::Unsupported => format!("the agent does not implement {method} (JSON-RPC -32601)"),
            Self::Failed(code) => refusal_summary(method, code),
            Self::SignInRequired => {
                format!("the agent requires sign-in for {method} (JSON-RPC -32000)")
            }
            Self::TimedOut(limit) => unanswered(method, limit).to_string(),
            Self::NotSent => format!("time ran out before Telmoni could send {method}"),
            Self::InvalidDirectory => format!(
                "the {} name cannot be sent to {method} as UTF-8",
                folder.unwrap_or("working folder")
            ),
        }
    }
}

const AUTH_STATUS: &str = "auth/status";
const SESSION_OPTIONS: &str = "session/options";

impl Said {
    pub fn sign_in_problem(&self) -> Option<String> {
        if self.sign_in != SignIn::Unknown {
            return None;
        }
        Some(match self.sign_in_error {
            Some(error) => error.reason(AUTH_STATUS, None),
            None if !self.capabilities.auth_status => {
                "the agent does not support sign-in checks (auth/status)".to_owned()
            }
            None => "the agent could not determine its sign-in status with auth/status".to_owned(),
        })
    }

    /// A choice missing here can still be offered by a live session.
    pub fn options_problem(&self, folder: &str) -> Option<String> {
        if !self.capabilities.sessions {
            Some(NO_SESSIONS.to_owned())
        } else if !self.capabilities.session_options {
            Some(
                "the agent does not support listing choices before a chat (session/options)"
                    .to_owned(),
            )
        } else {
            self.options_error
                .map(|error| error.reason(SESSION_OPTIONS, Some(folder)))
        }
    }

    pub fn models_problem(&self, folder: &str) -> Option<String> {
        self.models.is_none().then(|| {
            self.options_problem(folder).unwrap_or_else(|| {
                "the agent listed no models before a chat (session/options)".to_owned()
            })
        })
    }

    pub fn modes_problem(&self, folder: &str) -> Option<String> {
        self.modes.is_none().then(|| {
            self.options_problem(folder).unwrap_or_else(|| {
                "the agent listed no modes before a chat (session/options)".to_owned()
            })
        })
    }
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

/// How often one that waits for an agent looks whether to go on.
pub(crate) const GLANCE: Duration = Duration::from_millis(50);

/// Why an agent that went away could not be asked.
const STOPPED: &str = "the agent stopped before it answered";

/// Starts the agent `command` in `cwd`, asks what it can do, and stops it:
/// its version, whether it is signed in, and the models and modes a session
/// there would start with. No session is opened and nothing reaches a model.
/// It is asked only what it says it answers; the rest stays unknown.
pub fn ask(
    command: &Path,
    args: &[String],
    cwd: &Path,
    keeper: Option<&Path>,
    offered: Offered,
    patience: Patience,
) -> Result<Said> {
    let mut start = Command::new(command);
    start.args(args);
    let enough = AtomicBool::new(false);
    ask_command(start, cwd, keeper, offered, patience, &enough)
}

fn ask_command(
    start: Command,
    cwd: &Path,
    keeper: Option<&Path>,
    offered: Offered,
    patience: Patience,
    enough: &AtomicBool,
) -> Result<Said> {
    let (sender, heard) = channel();
    let mut agent = Process::start_command(start, cwd, keeper, move |message| {
        let _ = sender.send(message);
    })?;
    let said = asked(&mut agent, &heard, cwd, offered, patience, enough);
    agent.stop();
    said
}

/// [`ask`] for each of `agents`, a command with its arguments and the
/// versions offered to it, all at once: what each said, in their order. Once
/// there is `enough`, none is waited for any longer.
pub fn ask_each(
    agents: impl IntoIterator<Item = (Command, Offered)>,
    cwd: &Path,
    keeper: Option<&Path>,
    patience: Patience,
    enough: &AtomicBool,
) -> Vec<Result<Said>> {
    std::thread::scope(|scope| {
        let asking: Vec<_> = agents
            .into_iter()
            .map(|(command, offered)| {
                scope.spawn(move || ask_command(command, cwd, keeper, offered, patience, enough))
            })
            .collect();
        asking
            .into_iter()
            .map(|asked| asked.join().unwrap_or_else(|_| Err(anyhow!(STOPPED))))
            .collect()
    })
}

/// What an agent sends next, `until` then and while there is not `enough`.
fn next(
    heard: &Receiver<Incoming>,
    until: Instant,
    enough: &AtomicBool,
) -> Result<Incoming, RecvTimeoutError> {
    while !enough.load(Ordering::Relaxed) {
        let left = until.saturating_duration_since(Instant::now());
        match heard.recv_timeout(left.min(GLANCE)) {
            Err(RecvTimeoutError::Timeout) if left > GLANCE => {}
            said => return said,
        }
    }
    Err(RecvTimeoutError::Timeout)
}

fn asked(
    agent: &mut Process,
    heard: &Receiver<Incoming>,
    cwd: &Path,
    offered: Offered,
    patience: Patience,
    enough: &AtomicBool,
) -> Result<Said> {
    let deadline = Instant::now() + patience.answers;
    let mut sign_in = SignIn::Unknown;
    let mut answer = |method: &str, params: Value, mut notice: Option<&mut SignIn>| {
        let request = agent.request(method, params);
        loop {
            match next(heard, deadline, enough)? {
                Incoming::Response { id, result } if id == request => return Ok(result),
                Incoming::Response { .. } => {}
                Incoming::Request { id, .. } => agent.refuse(&id),
                Incoming::Notification { method, params } => {
                    if let Some(state) = notice.as_deref_mut() {
                        hear(&method, &params, state);
                    }
                }
                Incoming::Closed => return Err(RecvTimeoutError::Disconnected),
            }
        }
    };
    let started = initialize(offered, |params| {
        sign_in = SignIn::Unknown;
        answer("initialize", params, Some(&mut sign_in)).map_err(|why| match why {
            RecvTimeoutError::Disconnected => anyhow!(STOPPED),
            RecvTimeoutError::Timeout => unanswered("initialize", patience.answers),
        })
    })?;
    let protocol = started.protocol;
    let capabilities = started.capabilities;
    // A notice can arrive before the reply that authorizes it.
    if !capabilities.auth_status {
        sign_in = SignIn::Unknown;
    }
    let mut check = |method: &str, params: Value, state: &mut SignIn| -> Result<_> {
        if Instant::now() >= deadline {
            return Ok(Err(CheckError::NotSent));
        }
        let notice = capabilities.auth_status.then_some(&mut *state);
        match answer(method, params, notice) {
            Ok(Ok(value)) => Ok(Ok(value)),
            Ok(Err(why)) => {
                let error = CheckError::refused(&why);
                if error == CheckError::SignInRequired {
                    *state = SignIn::SignedOut;
                }
                Ok(Err(error))
            }
            Err(RecvTimeoutError::Disconnected) => bail!(STOPPED),
            Err(RecvTimeoutError::Timeout) if enough.load(Ordering::Relaxed) => {
                bail!("the check was interrupted")
            }
            Err(RecvTimeoutError::Timeout) => Ok(Err(CheckError::TimedOut(patience.answers))),
        }
    };
    let mut sign_in_error = None;
    if capabilities.auth_status {
        match check(AUTH_STATUS, json!({}), &mut sign_in)? {
            Ok(status) => sign_in = SignIn::said(&status),
            Err(why) => sign_in_error = Some(why),
        }
    }
    let (mut models_said, mut modes_said) = (None, None);
    let mut options_error = None;
    if capabilities.session_options {
        let checked = match cwd.to_str() {
            Some(cwd) => check(SESSION_OPTIONS, json!({ "cwd": cwd }), &mut sign_in)?,
            None => Err(CheckError::InvalidDirectory),
        };
        match checked {
            Ok(options) => {
                models_said = options
                    .get("configOptions")
                    .and_then(|options| protocol.models(options))
                    .map(|(_, offer)| offer);
                modes_said = protocol.modes(&options).map(|(_, offer)| offer);
            }
            Err(why) => options_error = Some(why),
        }
    }
    if capabilities.auth_status && sign_in == SignIn::Unknown {
        let until = (Instant::now() + patience.sign_in).min(deadline);
        while sign_in == SignIn::Unknown {
            match next(heard, until, enough) {
                Ok(Incoming::Notification { method, params }) => {
                    hear(&method, &params, &mut sign_in);
                }
                Ok(Incoming::Request { id, .. }) => agent.refuse(&id),
                Ok(Incoming::Response { .. }) => {}
                Ok(Incoming::Closed) | Err(_) => break,
            }
        }
    }
    Ok(Said {
        protocol,
        capabilities,
        version: text(&started.info, "version").map(str::to_owned),
        sign_in,
        sign_in_error,
        options_error,
        sign_in_with: if sign_in.ready() {
            None
        } else {
            sign_in_hint(protocol, &started.auth_methods)
        },
        models: models_said,
        modes: modes_said,
    })
}

/// What the agent says of each way to sign in that it sees to itself: ⚠ all
/// of them, since which one is of use only the person knows. Another kind
/// needs what this program does not do. A method's ID says nothing, and the
/// status response can contain private account details.
fn sign_in_hint(protocol: Protocol, methods: &Value) -> Option<String> {
    let mut hints: Vec<String> = Vec::new();
    for method in methods.as_array()? {
        if protocol.method_id(method).is_none_or(str::is_empty) {
            continue;
        }
        let said = ["description", "name"].into_iter().find_map(|key| {
            let line: Vec<_> = text(method, key)?.split_whitespace().collect();
            Some(printable(&line.join(" "))).filter(|hint| !hint.is_empty())
        });
        hints.extend(said.filter(|hint| !hints.contains(hint)));
    }
    (!hints.is_empty()).then(|| hints.join(" / "))
}

/// Keeps what a notification says of the agent's sign-in, its state alone.
/// Each says all of it, so "unknown" takes the place of what it said before.
fn hear(method: &str, params: &Value, sign_in: &mut SignIn) {
    if method == "auth/status_update" {
        *sign_in = SignIn::said(params);
    }
}
