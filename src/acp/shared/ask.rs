//! Asking an agent what it can do, with no session opened and nothing sent to
//! a model.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use super::message::{AUTH_REQUIRED, Incoming, text, unanswered};
use super::offer::Offer;
use super::process::Process;
use super::version::{Protocol, initialize};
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
    /// A v2 connection can be initialized without supporting chat sessions.
    pub sessions: bool,
    /// The agent's release, independent of the negotiated ACP version.
    pub version: Option<String>,
    pub sign_in: SignIn,
    /// What it says of how to sign in, unless it says it is. Display text,
    /// never a command to run.
    pub sign_in_with: Option<String>,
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
    offered: Protocol,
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
    offered: Protocol,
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

/// [`ask`] for each of `agents`, a command and its arguments, all at once:
/// what each said, in their order. Once there is `enough`, none is waited for
/// any longer.
pub fn ask_each(
    agents: impl IntoIterator<Item = Command>,
    cwd: &Path,
    keeper: Option<&Path>,
    offered: Protocol,
    patience: Patience,
    enough: &AtomicBool,
) -> Vec<Result<Said>> {
    std::thread::scope(|scope| {
        let asking: Vec<_> = agents
            .into_iter()
            .map(|command| {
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
    offered: Protocol,
    patience: Patience,
    enough: &AtomicBool,
) -> Result<Said> {
    let deadline = Instant::now() + patience.answers;
    let mut sign_in = SignIn::Unknown;
    let answer = |agent: &mut Process, method: &str, params: Value, sign_in: &mut SignIn| {
        let request = agent.request(method, params);
        loop {
            match next(heard, deadline, enough) {
                Ok(Incoming::Response { id, result }) if id == request => return Ok(result),
                Ok(Incoming::Response { .. }) => {}
                Ok(Incoming::Request { id, .. }) => agent.refuse(&id),
                Ok(Incoming::Notification { method, params }) => hear(&method, &params, sign_in),
                Ok(Incoming::Closed) | Err(RecvTimeoutError::Disconnected) => bail!(STOPPED),
                Err(RecvTimeoutError::Timeout) => return Err(unanswered(method, patience.answers)),
            }
        }
    };
    let started = initialize(offered, |params| {
        sign_in = SignIn::Unknown;
        answer(agent, "initialize", params, &mut sign_in)
    })?;
    let protocol = started.protocol;
    let says_sign_in = started.auth_status;
    if says_sign_in && let Ok(status) = answer(agent, "auth/status", json!({}), &mut sign_in)? {
        sign_in = SignIn::said(&status);
    }
    let (mut models_said, mut modes_said) = (None, None);
    // A folder whose name is no text cannot be named to an agent.
    if let Some(cwd) = cwd.to_str()
        && started.session_options
    {
        match answer(
            agent,
            "session/options",
            json!({ "cwd": cwd }),
            &mut sign_in,
        )? {
            Ok(options) => {
                models_said = options
                    .get("configOptions")
                    .and_then(|options| protocol.models(options))
                    .map(|(_, offer)| offer);
                modes_said = protocol.modes(&options).map(|(_, offer)| offer);
            }
            Err(refusal) if refusal.code == AUTH_REQUIRED => sign_in = SignIn::SignedOut,
            Err(_) => {}
        }
    }
    if says_sign_in && sign_in == SignIn::Unknown {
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
        sessions: started.sessions,
        version: text(&started.info, "version").map(str::to_owned),
        sign_in,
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
