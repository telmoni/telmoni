//! The Agent Client Protocol from the client's side: one agent started as a
//! child process, JSON-RPC over its input and output, a message a line.
//!
//! ⚠ What an agent sends can name the account it is signed in to, so nothing
//! here logs incoming method names or payloads.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use agent_client_protocol::{Lines, RawJsonRpcMessage};
use anyhow::{Context, Result, bail};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use serde_json::Value;
use tracing::debug;

mod shared;
pub(crate) mod v1;
mod v2;
pub(crate) use v2::{CHANGE_PATHS, TERMINAL_CHANGE};

/// This extension reports a plan limit only when the worker measures it.
pub(crate) const PLAN_LIMIT: &str = "_claude/rateLimit";

use protocol::{ClientNotification, ClientRequest};
pub use shared::asking::{PATIENCE, Patience, Said, SignIn, ask, ask_each};
pub(crate) use shared::asking::{ask_programs, unanswered};
use shared::group::{DONE, GroupSignal, LAST_WORDS, signal_group, spawned, watcher};
pub use shared::group::{WATCH_COMMAND, watch};
pub(crate) use shared::group::{end_group, own_group};
#[cfg(target_os = "linux")]
use shared::review;
pub(crate) use v1::offers::Modes;
pub use v1::offers::{Choice, Offer, mode_option, models, modes};
pub use v1::protocol;
pub use v1::requests::{
    PERMISSION, PROTOCOL_VERSION, UPDATE, cancel, cancelled, initialize, new_session, opened,
    prompt, selected, set_mode, set_option, started,
};
pub(crate) use v1::requests::{called, new_session_with_servers, prompt_blocks, stopped, turn};

/// What an agent sent, as the protocol's SDK read it.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// Its answer to the request this client numbered `id`.
    Response {
        id: u64,
        result: Result<Answer, RpcError>,
    },
    /// What it says as its turn goes on.
    Update(Box<protocol::SessionUpdate>),
    /// The agent cleared a context counter or has yet to report both.
    IncompleteUsage(Option<protocol::Meta>),
    /// Its request for leave to do something, to be answered under `id`.
    Permission {
        id: Value,
        request: Box<protocol::RequestPermissionRequest>,
    },
    /// The authoritative answer when a streamed message has been replaced.
    Revised(Vec<protocol::ContentChunk>),
    /// An unanswered request the agent has withdrawn.
    Withdrawn(Value),
    /// The second-version worker inserted this prompt in its conversation.
    Inserted(u64),
    /// The prompt outlived its deadline. Further prompts need a fresh connection.
    Expired(u64),
    /// What it says of its sign-in, unasked.
    SignIn(protocol::AuthState),
    /// Its output ended: it exited, or closed the pipe.
    Closed,
}

/// An agent's answer to a request, by the request it answers.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Started(Box<protocol::InitializeResponse>),
    Opened(Box<protocol::NewSessionResponse>),
    Turn(protocol::PromptResponse),
    /// The worker confirmed cancellation before it inserted the prompt.
    NotInserted,
    /// A session's options after one was set.
    Options(Vec<protocol::SessionConfigOption>),
    ModeSet,
    SignIn(protocol::AuthState),
    Offers(Box<protocol::SessionOptionsResponse>),
}

/// An agent's refusal of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl From<agent_client_protocol::Error> for RpcError {
    /// With what the error says besides its message, where that is text.
    fn from(error: agent_client_protocol::Error) -> Self {
        let message = match error.data {
            Some(Value::String(more)) => format!("{}: {more}", error.message),
            _ => error.message,
        };
        Self::reported(i32::from(error.code), &message)
    }
}

impl RpcError {
    /// A worker's diagnostic can reach the terminal, the editor and a saved handover.
    fn reported(code: i32, message: &str) -> Self {
        let message = crate::transport::one_line(message);
        let message = if crate::chat::memories::secret_like(&message).is_some() {
            "the agent reported an error containing a possible credential".to_owned()
        } else {
            message
        };
        Self {
            code: i64::from(code),
            message,
        }
    }

    /// A failure of this client's own making.
    fn ours(message: &str) -> Self {
        Self {
            code: i64::from(i32::from(agent_client_protocol::ErrorCode::INTERNAL_ERROR)),
            message: message.to_owned(),
        }
    }

    pub(crate) fn stalled() -> Self {
        Self::ours("the agent did not finish its turn before the deadline; the turn was given up")
    }

    /// Whether it is the protocol's refusal of a request that needs a
    /// sign-in first.
    pub fn wants_sign_in(&self) -> bool {
        i32::try_from(self.code)
            .is_ok_and(|code| protocol::ErrorCode::from(code) == protocol::ErrorCode::AuthRequired)
    }
}

/// How long an agent has to exit once its input closes, and once it is
/// told to, before its process group is ended for it.
const GRACE: Duration = Duration::from_secs(3);

/// A running agent. Dropped, it is stopped.
#[derive(Debug)]
pub struct Agent {
    /// Its process id, which is its process group's too.
    group: u32,
    /// What is to be sent, taken by the thread that holds its connection.
    outbox: Option<UnboundedSender<Outgoing>>,
    /// Set once nothing more can be written to it.
    gone: Arc<AtomicBool>,
    /// Signalled, then closed, once the agent has exited.
    exited: Receiver<()>,
    watch: Option<Child>,
    stopped: bool,
    next_id: u64,
    #[cfg(target_os = "linux")]
    review: Option<review::Review>,
}

fn program(command: &Path, args: &[String]) -> Command {
    let mut program = Command::new(command);
    program.args(args);
    program
}

impl Agent {
    /// Starts `command` in `cwd`, in a process group of its own, and hands
    /// `sink` each message it sends and then [`Incoming::Closed`], from
    /// threads that end with it. `watch` is this binary, started as the
    /// process that ends the agent's group if this one dies first.
    /// ⚠ `NO_BROWSER` tells an agent not to offer a sign-in: the person
    /// signs in to it themselves.
    pub fn start(
        command: &Path,
        args: &[String],
        cwd: &Path,
        watch: Option<&Path>,
        sink: impl Fn(Incoming) + Send + Sync + 'static,
    ) -> Result<Self> {
        Self::launch(program(command, args), cwd, watch, sink)
    }

    /// Starts the adapter in a copy of the working files in `cwd`, made
    /// first and deleted with the agent, and says where the copy is. ⚠ The
    /// agent is not closed off: the copy only takes what it writes where
    /// it stands.
    pub fn review(
        command: &Path,
        args: &[String],
        cwd: &Path,
        watch: Option<&Path>,
        git_environment: &[(&str, std::ffi::OsString)],
        cancelled: &AtomicBool,
        sink: impl Fn(Incoming) + Send + Sync + 'static,
    ) -> Result<(Self, PathBuf)> {
        Self::review_program(
            program(command, args),
            cwd,
            watch,
            git_environment,
            cancelled,
            sink,
        )
    }

    pub(crate) fn review_program(
        command: Command,
        cwd: &Path,
        watch: Option<&Path>,
        git_environment: &[(&str, std::ffi::OsString)],
        cancelled: &AtomicBool,
        sink: impl Fn(Incoming) + Send + Sync + 'static,
    ) -> Result<(Self, PathBuf)> {
        #[cfg(target_os = "linux")]
        {
            review::check_cancelled(cancelled)?;
            let review = review::Review::new()?;
            review.copy_working_files(cwd, git_environment, cancelled)?;
            review::check_cancelled(cancelled)?;
            let tree = review.tree();
            let mut agent = Self::launch(command, &tree, watch, sink)?;
            agent.review = Some(review);
            Ok((agent, tree))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (command, cwd, watch, git_environment, cancelled, sink);
            bail!("a review's copy of the files is made on Linux alone")
        }
    }

    /// Starts the adapter in the folder `within` of the checkout `tree`,
    /// a run's own, and says where that folder is. ⚠ Not closed off, as
    /// a reviewer is not.
    pub fn apart(
        command: &Path,
        args: &[String],
        checkout: (&Path, &Path),
        watch: Option<&Path>,
        sink: impl Fn(Incoming) + Send + Sync + 'static,
    ) -> Result<(Self, PathBuf)> {
        Self::apart_program(program(command, args), checkout, watch, sink)
    }

    pub(crate) fn apart_program(
        command: Command,
        (tree, within): (&Path, &Path),
        watch: Option<&Path>,
        sink: impl Fn(Incoming) + Send + Sync + 'static,
    ) -> Result<(Self, PathBuf)> {
        let folder = checkout_folder(tree, within)?;
        Ok((Self::launch(command, &folder, watch, sink)?, folder))
    }

    pub(crate) fn launch(
        mut start: Command,
        cwd: &Path,
        watch: Option<&Path>,
        sink: impl Fn(Incoming) + Send + Sync + 'static,
    ) -> Result<Self> {
        #[cfg(windows)]
        if Path::new(start.get_program())
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ["cmd", "bat"]
                    .iter()
                    .any(|kind| ext.eq_ignore_ascii_case(kind))
            })
            && (start
                .get_program()
                .to_string_lossy()
                .contains(['%', '!', '^', '"', '\r', '\n'])
                || start.get_args().any(|arg| {
                    !arg.to_str().is_some_and(|s| {
                        s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_=.:/@+".contains(&b))
                    })
                }))
        {
            bail!("this agent's Windows command shim needs a native program for these arguments");
        }
        start
            .current_dir(cwd)
            .env("NO_BROWSER", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        own_group(&mut start);
        let mut child = spawned(&mut start)
            .with_context(|| format!("starting {}", Path::new(start.get_program()).display()))?;
        let group = child.id();
        let watch = watch.and_then(|binary| watcher(binary, group));
        let stdin = child.stdin.take().context("the agent has no input")?;
        let stdout = child.stdout.take().context("the agent has no output")?;
        let sink: Sink = Arc::new(sink);
        // `Closed` is said once, by whichever thread learns of it first.
        let closed = Arc::new(AtomicBool::new(false));
        let gone = Arc::new(AtomicBool::new(false));
        let (read, all_read) = channel::<()>();
        let (exit, exited) = channel::<()>();
        let (lines, heard) = unbounded::<String>();
        let (outbox, outgoing) = unbounded::<Outgoing>();
        std::thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            let mut line = Vec::new();
            // Bytes, not text: one that is no UTF-8 must not end the reading.
            while stdout
                .read_until(b'\n', &mut line)
                .is_ok_and(|read| read > 0)
            {
                let text = String::from_utf8_lossy(&line);
                if is_message(&text) {
                    if lines.unbounded_send(text.trim_end().to_owned()).is_err() {
                        break;
                    }
                } else {
                    debug!("a line from the agent that is no message, skipped");
                }
                line.clear();
            }
        });
        let connection = Connection {
            stdin,
            heard,
            outgoing,
            sink: Arc::clone(&sink),
            closed: Arc::clone(&closed),
            gone: Arc::clone(&gone),
        };
        std::thread::spawn(move || {
            connection.hold(v2::Limits::default());
            drop(read);
        });
        let child_gone = Arc::clone(&gone);
        std::thread::spawn(move || {
            let _ = child.wait();
            let _ = exit.send(());
            // Its last lines first; but something it started may hold its
            // output open long after it, and the chat must not wait on that.
            let _ = all_read.recv_timeout(LAST_WORDS);
            close(&sink, &closed, &child_gone);
        });
        Ok(Self {
            group,
            outbox: Some(outbox),
            gone,
            exited,
            watch,
            stopped: false,
            next_id: 0,
            #[cfg(target_os = "linux")]
            review: None,
        })
    }

    /// Sends a request and returns the id its response will carry.
    pub fn request(&mut self, request: ClientRequest) -> Result<u64> {
        let id = self.next_id + 1;
        debug!(method = request.method(), id, "to the agent");
        self.send(Outgoing::Request(id, Box::new(request)))?;
        self.next_id = id;
        Ok(id)
    }

    pub fn notify(&mut self, notification: ClientNotification) -> Result<()> {
        debug!(method = notification.method(), "to the agent");
        self.send(Outgoing::Notify(notification))
    }

    /// Answers the agent's permission request `id`.
    pub fn respond(
        &mut self,
        id: &Value,
        answer: protocol::RequestPermissionResponse,
    ) -> Result<()> {
        self.send(Outgoing::Answer(id.clone(), answer))
    }

    fn send(&mut self, message: Outgoing) -> Result<()> {
        let outbox = self.outbox.as_ref().context("the agent has stopped")?;
        if self.gone.load(Ordering::SeqCst) || outbox.unbounded_send(message).is_err() {
            bail!("the agent has stopped");
        }
        Ok(())
    }

    /// Ends the agent: its input closed, then time to exit, then its whole
    /// process group ended, so nothing it started is left running.
    pub fn stop(&mut self) {
        if std::mem::replace(&mut self.stopped, true) {
            return;
        }
        self.outbox = None;
        if !self.exits_within(GRACE) {
            signal_group(self.group, GroupSignal::Terminate);
            if !self.exits_within(GRACE) {
                signal_group(self.group, GroupSignal::Kill);
            }
        }
        // What it started may have outlived it, in its group.
        end_group(self.group);
        if let Some(mut watch) = self.watch.take() {
            if let Some(mut told) = watch.stdin.take() {
                let _ = told.write_all(DONE);
            }
            let _ = watch.wait();
        }
    }

    fn exits_within(&self, limit: Duration) -> bool {
        // Signalled, or closed after it was: either way it has exited.
        !matches!(
            self.exited.recv_timeout(limit),
            Err(RecvTimeoutError::Timeout)
        )
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The folder `within` of the checkout `tree`, where a run's agent and a
/// project's tests are started.
fn checkout_folder(tree: &Path, within: &Path) -> Result<PathBuf> {
    if !crate::chat::snapshots::downward(within) {
        bail!("a run's folder must be inside its checkout");
    }
    Ok(tree.canonicalize()?.join(within))
}

/// The file a reviewer names by its place in its copy, as the folder has it.
pub(crate) fn copied(path: &Path) -> Option<&Path> {
    #[cfg(target_os = "linux")]
    {
        review::copied(path)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        None
    }
}

/// How long Git is given to read a run's checkout, in seconds.
const READING: u32 = 300;

/// How Git is started to read the run's checkout `tree`, with the chat's
/// store `store` and the run's own folder `own`: stopped once it has taken
/// [`READING`] where the system can, since an agent changes what it reads.
pub(crate) fn checkout_view(
    tree: &Path,
    store: &Path,
    own: &Path,
) -> Result<crate::chat::runs::View> {
    let git = crate::chat::snapshots::GIT;
    let start = if Path::new(TIMEOUT).is_file() {
        vec![
            TIMEOUT.into(),
            "-k".into(),
            "5".into(),
            READING.to_string().into(),
            git.into(),
        ]
    } else {
        vec![git.into()]
    };
    Ok(crate::chat::runs::View {
        start,
        store: store.canonicalize()?,
        work: tree.canonicalize()?,
        own: own.canonicalize()?,
    })
}

const TIMEOUT: &str = "/usr/bin/timeout";

/// The command that runs a project's tests, `command`, with the system's
/// shell in the folder `within` of the checkout `tree`. ⚠ The code it runs
/// may be an agent's, and it runs as the person's own tests do.
pub(crate) fn tests_apart(
    command: &str,
    tree: &Path,
    within: &Path,
) -> Result<(Command, Box<dyn Send>)> {
    let mut start = Command::new("/bin/sh");
    start
        .args(["-c", command])
        .current_dir(checkout_folder(tree, within)?);
    Ok((start, Box::new(())))
}

/// Whether `line` from an agent is a message: an object with a method or an id.
fn is_message(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|message| {
        message.is_object()
            && (text(&message, "method").is_some()
                || message.get("id").is_some_and(|id| !id.is_null()))
    })
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

type Sink = Arc<dyn Fn(Incoming) + Send + Sync>;

/// Once either the child or its connection closes, later sends must fail.
fn close(sink: &Sink, closed: &AtomicBool, gone: &AtomicBool) {
    gone.store(true, Ordering::SeqCst);
    if !closed.swap(true, Ordering::SeqCst) {
        sink(Incoming::Closed);
    }
}

/// What the chat's threads hand the connection to send.
#[derive(Debug)]
enum Outgoing {
    Request(u64, Box<ClientRequest>),
    Notify(ClientNotification),
    /// The answer to the agent's permission request of that id.
    Answer(Value, protocol::RequestPermissionResponse),
}

/// One agent's connection, the SDK's, held on a thread of its own.
struct Connection {
    stdin: ChildStdin,
    heard: UnboundedReceiver<String>,
    outgoing: UnboundedReceiver<Outgoing>,
    sink: Sink,
    closed: Arc<AtomicBool>,
    gone: Arc<AtomicBool>,
}

impl Connection {
    /// Holds the connection until the agent's output ends or nothing more
    /// is to be sent, then says `Closed`. The agent is offered the
    /// protocol's second version and spoken to in the one it selects.
    fn hold(self, limits: v2::Limits) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build();
        self.hold_on(runtime, limits);
    }

    /// As `hold`, on `runtime`: one that could not be built ends the agent's
    /// connection as its exit does.
    fn hold_on(self, runtime: std::io::Result<tokio::runtime::Runtime>, limits: v2::Limits) {
        let Self {
            stdin,
            heard,
            mut outgoing,
            sink,
            closed,
            gone,
        } = self;
        let Ok(runtime) = runtime else {
            close(&sink, &closed, &gone);
            return;
        };
        // Shared, so the first version's connection can take over the pipes
        // of an agent that turned the second down.
        let (write, pending) = channel::<(
            String,
            futures::channel::oneshot::Sender<std::io::Result<()>>,
        )>();
        let failed = Arc::clone(&gone);
        std::thread::spawn(move || {
            let mut stdin = stdin;
            for (mut line, written) in pending {
                line.push('\n');
                let result = stdin
                    .write_all(line.as_bytes())
                    .and_then(|()| stdin.flush());
                if result.is_err() {
                    failed.store(true, Ordering::SeqCst);
                    let _ = written.send(result);
                    break;
                }
                let _ = written.send(result);
            }
        });
        let heard = Arc::new(Mutex::new(heard));
        let initialize = Arc::new(OnceLock::new());
        let offer = Arc::clone(&initialize);
        let transport = move |mut negotiated: Option<futures::channel::oneshot::Receiver<()>>| {
            let initialize = Arc::clone(&offer);
            // An agent that stops draining stdin must not block the SDK thread's deadlines.
            let writer = futures::sink::unfold(write.clone(), |write, line: String| async move {
                let (done, written) = futures::channel::oneshot::channel();
                write
                    .send((line, done))
                    .map_err(|_| std::io::ErrorKind::BrokenPipe)?;
                written
                    .await
                    .map_err(|_| std::io::ErrorKind::BrokenPipe)??;
                Ok::<_, std::io::Error>(write)
            });
            let heard = Arc::clone(&heard);
            let mut answered = false;
            let lines = futures::stream::poll_fn(move |context| {
                // Leave the very next frame on the pipes for the selected version.
                if answered && let Some(wait) = &mut negotiated {
                    if std::task::ready!(std::pin::Pin::new(wait).poll(context)).is_err() {
                        return std::task::Poll::Ready(None);
                    }
                    negotiated = None;
                }
                let line = match heard.lock() {
                    Ok(mut heard) => std::task::ready!(heard.poll_next_unpin(context)),
                    Err(_) => None,
                };
                if negotiated.is_some()
                    && let (Some(id), Some(line)) = (initialize.get(), &line)
                    && let Ok(message) = serde_json::from_str::<RawJsonRpcMessage>(line)
                {
                    answered = message.response_id() == Some(id);
                }
                std::task::Poll::Ready(line)
            });
            Lines::new(Box::pin(writer), lines.map(Ok))
        };
        let held = async {
            let first = match outgoing.next().await {
                Some(Outgoing::Request(id, request))
                    if matches!(*request, ClientRequest::InitializeRequest(_)) =>
                {
                    let (selected, wait) = futures::channel::oneshot::channel();
                    match v2::hold(
                        transport(Some(wait)),
                        id,
                        outgoing,
                        Arc::clone(&sink),
                        initialize,
                        selected,
                        limits,
                    )
                    .await?
                    {
                        v2::Ended::Over => return Ok(()),
                        v2::Ended::First(started, rest) => {
                            outgoing = rest;
                            let result = Ok(Answer::Started(started));
                            sink(Incoming::Response { id, result });
                            None
                        }
                    }
                }
                Some(other) => Some(other),
                None => return Ok(()),
            };
            let outgoing = futures::stream::iter(first).chain(outgoing);
            v1::hold(transport(None), outgoing, Arc::clone(&sink)).await
        };
        if let Err(why) = runtime.block_on(held) {
            debug!(code = i32::from(why.code), "the agent's connection ended");
        }
        close(&sink, &closed, &gone);
    }
}

/// Whether a request failed because the agent's connection ended, which
/// `Closed` says, not a response.
fn lost_with_the_agent(error: &agent_client_protocol::Error) -> bool {
    agent_client_protocol::is_incoming_transport_closed(error)
        || agent_client_protocol::is_connection_terminated(error)
}

/// A single `Closed` event accounts for all replies lost when the agent disconnects.
fn send_response(sink: &Sink, id: u64, result: Result<Answer, agent_client_protocol::Error>) {
    if result.as_ref().is_err_and(lost_with_the_agent) {
        return;
    }
    sink(Incoming::Response {
        id,
        result: result.map_err(RpcError::from),
    });
}

#[cfg(test)]
mod tests {
    use super::{Connection, Incoming, is_message, v2};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A runtime that cannot be built says `Closed` once, marks the agent gone and closes its input.
    #[cfg(unix)]
    #[test]
    fn a_connection_without_its_runtime_closes_once() {
        use std::io::Read;
        use std::process::{Command, Stdio};

        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (_lines, heard) = futures::channel::mpsc::unbounded();
        let (_send, outgoing) = futures::channel::mpsc::unbounded();
        let (said, events) = std::sync::mpsc::channel();
        let (closed, gone) = (Arc::new(AtomicBool::new(false)), Arc::default());
        let connection = Connection {
            stdin: child.stdin.take().unwrap(),
            heard,
            outgoing,
            sink: Arc::new(move |event| {
                let _ = said.send(event);
            }),
            closed: Arc::clone(&closed),
            gone: Arc::clone(&gone),
        };
        let failed = Err(std::io::Error::other("no runtime"));
        connection.hold_on(failed, v2::Limits::default());
        assert_eq!(events.try_recv().unwrap(), Incoming::Closed);
        assert!(events.try_recv().is_err());
        assert!(gone.load(Ordering::SeqCst) && closed.load(Ordering::SeqCst));
        // `cat` sees its input end, so nothing holds the agent open.
        let mut rest = Vec::new();
        child.stdout.take().unwrap().read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty());
        assert!(child.wait().unwrap().success());
    }

    /// A line is a message when it is an object with a method or an id.
    #[test]
    fn a_line_is_a_message_by_its_method_or_id() {
        for line in [
            r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}"#,
            r#"{"id":"a","method":"session/request_permission","params":{"x":1}}"#,
            r#"{"method":"session/update"}"#,
        ] {
            assert!(is_message(line), "{line}");
        }
        for line in ["", "not json", "{}", r#"{"id":null}"#, "[]"] {
            assert!(!is_message(line), "{line}");
        }
    }
}
