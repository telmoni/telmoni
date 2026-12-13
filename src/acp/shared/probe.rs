//! A question put to an agent outside a chat: started, asked what it offers
//! and whether it is signed in, and stopped.

use std::path::Path;
use std::process::Command;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};

use crate::acp::v1::asking;
use crate::acp::{Agent, Incoming, Said, SignIn, program};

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

/// Probes only advertised capabilities without opening a session or prompting a model.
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

/// A zero-length receive would still drain queued messages past the deadline.
pub(crate) fn receive_before<T>(
    events: &Receiver<T>,
    deadline: Instant,
) -> Result<T, RecvTimeoutError> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(RecvTimeoutError::Timeout);
    }
    events.recv_timeout(left)
}

fn asked(
    agent: &mut Agent,
    heard: &Receiver<Incoming>,
    cwd: &Path,
    patience: Patience,
) -> Result<Said> {
    let deadline = Instant::now() + patience.answers;
    let (mut said, says_sign_in) = asking::questions(cwd, |request, sign_in| {
        let method = request.method().to_owned();
        let Ok(sent) = agent.request(request) else {
            bail!(STOPPED);
        };
        loop {
            match receive_before(heard, deadline) {
                Ok(Incoming::Response { id, result }) if id == sent => return Ok(result),
                Ok(Incoming::SignIn(state)) => *sign_in = sign_in.or_said(state),
                Ok(Incoming::Closed) | Err(RecvTimeoutError::Disconnected) => bail!(STOPPED),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => {
                    return Err(unanswered(&method, patience.answers));
                }
            }
        }
    })?;
    if says_sign_in && said.sign_in == SignIn::Unknown {
        let until = (Instant::now() + patience.sign_in).min(deadline);
        while said.sign_in == SignIn::Unknown {
            match receive_before(heard, until) {
                Ok(Incoming::SignIn(state)) => said.sign_in = said.sign_in.or_said(state),
                Ok(Incoming::Closed) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }
    Ok(said)
}

/// A message already queued does not let a wait go past its deadline.
#[test]
fn a_queued_message_cannot_extend_a_deadline() -> Result<()> {
    let (send, events) = channel();
    send.send(())?;
    assert_eq!(
        receive_before(&events, Instant::now()),
        Err(RecvTimeoutError::Timeout)
    );
    assert_eq!(events.try_recv(), Ok(()));
    Ok(())
}
