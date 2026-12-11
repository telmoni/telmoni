//! The Agent Client Protocol from the client's side: one agent started as a
//! child process, JSON-RPC over its input and output, a message a line.
//!
//! ⚠ What an agent sends can name the account it is signed in to, so nothing
//! here logs a message's contents: a method's name, never its parameters.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_client_protocol::schema::ProtocolVersion;
pub use agent_client_protocol::v1::schema as protocol;
use agent_client_protocol::v1::schema::{ClientNotification, ClientRequest};
use agent_client_protocol::v1::{ConnectionTo, Dispatch, Responder, SessionMessage};
use agent_client_protocol::{Client, Handled, Lines};
use anyhow::{Context, Result, anyhow, bail};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use serde::Deserialize;
use serde_json::Value;
use tracing::debug;

use crate::transport::printable;
#[cfg(target_os = "linux")]
#[path = "review.rs"]
mod review;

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
    /// Its request for leave to do something, to be answered under `id`.
    Permission {
        id: Value,
        request: Box<protocol::RequestPermissionRequest>,
    },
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
        Self {
            code: i64::from(i32::from(error.code)),
            message,
        }
    }
}

impl RpcError {
    /// A failure of this client's own making.
    fn ours(message: &str) -> Self {
        Self {
            code: i64::from(i32::from(agent_client_protocol::ErrorCode::INTERNAL_ERROR)),
            message: message.to_owned(),
        }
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
        let mut start = Command::new(command);
        start.args(args).current_dir(cwd).env("NO_BROWSER", "1");
        Self::launch(start, watch, sink)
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
        #[cfg(target_os = "linux")]
        {
            review::check_cancelled(cancelled)?;
            let review = review::Review::new()?;
            review.copy_working_files(cwd, git_environment, cancelled)?;
            review::check_cancelled(cancelled)?;
            let tree = review.tree();
            let mut agent = Self::start(command, args, &tree, watch, sink)?;
            agent.review = Some(review);
            Ok((agent, tree))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (command, args, cwd, watch, git_environment, cancelled, sink);
            bail!("a review's copy of the files is made on Linux alone")
        }
    }

    /// Starts the adapter in the folder `within` of the checkout `tree`,
    /// a run's own, and says where that folder is. ⚠ Not closed off, as
    /// a reviewer is not.
    pub fn apart(
        command: &Path,
        args: &[String],
        (tree, within): (&Path, &Path),
        watch: Option<&Path>,
        sink: impl Fn(Incoming) + Send + Sync + 'static,
    ) -> Result<(Self, PathBuf)> {
        let folder = checkout_folder(tree, within)?;
        Ok((Self::start(command, args, &folder, watch, sink)?, folder))
    }

    fn launch(
        mut start: Command,
        watch: Option<&Path>,
        sink: impl Fn(Incoming) + Send + Sync + 'static,
    ) -> Result<Self> {
        start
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
            connection.hold();
            drop(read);
        });
        std::thread::spawn(move || {
            let _ = child.wait();
            let _ = exit.send(());
            // Its last lines first; but something it started may hold its
            // output open long after it, and the chat must not wait on that.
            let _ = all_read.recv_timeout(LAST_WORDS);
            if !closed.swap(true, Ordering::SeqCst) {
                sink(Incoming::Closed);
            }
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
            signal_group(self.group, "TERM");
            if !self.exits_within(GRACE) {
                signal_group(self.group, "KILL");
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

/// How long an agent that has exited is given for its last lines to be read.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// Starts `command`, trying again while its file is still open for
/// writing, as one just installed or updated can be for a moment.
fn spawned(command: &mut Command) -> std::io::Result<Child> {
    let mut tries = 0;
    loop {
        match command.spawn() {
            Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            started => return started,
        }
    }
}

/// What the watching process is sent when the agent was stopped in order.
const DONE: &[u8] = b"q";

/// Runs as the watching process: waits on `told`, this binary's input, and
/// unless told the agent was stopped, ends the process group `group`. Its
/// input closes when the process that started it dies, however it dies.
pub fn watch(group: u32, mut told: impl Read) {
    let mut byte = [0u8; 1];
    if matches!(told.read(&mut byte), Ok(1)) && byte == *DONE {
        return;
    }
    end_group(group);
}

/// Ends what is left of `group`: asked to, then after the grace made to.
/// ⚠ Each signal goes only to a group that still has a process in it, since
/// an id whose group has emptied can come to name another.
pub(crate) fn end_group(group: u32) {
    if !signal_group(group, "0") {
        return;
    }
    signal_group(group, "TERM");
    let deadline = Instant::now() + GRACE;
    while signal_group(group, "0") {
        if Instant::now() >= deadline {
            signal_group(group, "KILL");
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The hidden command `main` gives the watching process.
pub const WATCH_COMMAND: &str = "__watch";

fn watcher(binary: &Path, group: u32) -> Option<Child> {
    let mut start = Command::new(binary);
    start
        .arg(WATCH_COMMAND)
        .arg(group.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // A group of its own, so what ends this process's group leaves it to act.
    own_group(&mut start);
    match start.spawn() {
        Ok(child) => Some(child),
        Err(err) => {
            debug!("no watching process for the agent: {err}");
            None
        }
    }
}

/// Starts what `command` starts in a process group of its own, which
/// `end_group` can then end whole.
#[cfg(unix)]
pub(crate) fn own_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(unix))]
pub(crate) fn own_group(_command: &mut Command) {}

/// Sends `signal` to every process in `group`, and says whether there was
/// one to send it to; signal `0` only asks.
#[cfg(unix)]
fn signal_group(group: u32, signal: &str) -> bool {
    // 0 and 1 would name this process's own group and every process.
    if group <= 1 {
        return false;
    }
    let sent = Command::new("/bin/kill")
        .arg(format!("-{signal}"))
        .arg(format!("-{group}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match sent {
        Ok(status) => status.success(),
        Err(err) => {
            debug!("no /bin/kill to end the agent's processes with: {err}");
            false
        }
    }
}

#[cfg(not(unix))]
fn signal_group(_group: u32, _signal: &str) -> bool {
    false
}

/// Whether `line` from an agent is a message: an object with a method or an id.
fn is_message(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|message| {
        message.is_object()
            && (text(&message, "method").is_some()
                || message.get("id").is_some_and(|id| !id.is_null()))
    })
}

type Sink = Arc<dyn Fn(Incoming) + Send + Sync>;

/// What the chat's threads hand the connection to send.
#[derive(Debug)]
enum Outgoing {
    Request(u64, Box<ClientRequest>),
    Notify(ClientNotification),
    /// The answer to the agent's permission request of that id.
    Answer(Value, protocol::RequestPermissionResponse),
}

/// The agent's permission requests still to be answered, by their ids.
type Asks = Arc<Mutex<HashMap<String, Responder<protocol::RequestPermissionResponse>>>>;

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
    /// is to be sent, then says `Closed`.
    fn hold(self) {
        let Self {
            stdin,
            heard,
            mut outgoing,
            sink,
            closed,
            gone,
        } = self;
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build() else {
            return;
        };
        let written = Arc::clone(&gone);
        let writer = futures::sink::unfold(stdin, move |mut stdin, mut line: String| {
            let written = Arc::clone(&written);
            async move {
                line.push('\n');
                let wrote = stdin
                    .write_all(line.as_bytes())
                    .and_then(|()| stdin.flush());
                if wrote.is_err() {
                    written.store(true, Ordering::SeqCst);
                }
                wrote.map(|()| stdin)
            }
        });
        let transport = Lines::new(Box::pin(writer), heard.map(Ok));
        let asks = Asks::default();
        let (unasked, asked) = (Arc::clone(&sink), Arc::clone(&asks));
        let open = Arc::new(AtomicBool::new(false));
        let opened = Arc::clone(&open);
        let answers = Arc::clone(&sink);
        let held = Client
            .v1()
            .on_receive_dispatch(
                async move |dispatch: Dispatch, _connection| {
                    outside(dispatch, &unasked, opened.load(Ordering::SeqCst))
                },
                agent_client_protocol::on_receive_dispatch!(),
            )
            .connect_with(transport, async move |connection| {
                // The one session this agent holds, and the prompts sent it.
                let mut prompts: Option<UnboundedSender<ToSession>> = None;
                loop {
                    let next = futures::future::select(
                        outgoing.next(),
                        Box::pin(connection.incoming_closed()),
                    );
                    let futures::future::Either::Left((Some(message), _)) = next.await else {
                        return Ok(());
                    };
                    match message {
                        Outgoing::Request(id, request) => match *request {
                            ClientRequest::NewSessionRequest(request) => {
                                let (sender, sent) = unbounded();
                                prompts = Some(sender);
                                let session = Session {
                                    sink: Arc::clone(&answers),
                                    asks: Arc::clone(&asked),
                                    open: Arc::clone(&open),
                                };
                                let opening = connection.build_session_from(request);
                                connection.spawn(session.hold(id, opening, sent))?;
                            }
                            ClientRequest::PromptRequest(request) => {
                                let sent = prompts.as_ref().is_some_and(|prompts| {
                                    prompts
                                        .unbounded_send(ToSession::Prompt(id, request))
                                        .is_ok()
                                });
                                if !sent {
                                    let result = Err(RpcError::ours("no session to prompt"));
                                    answers(Incoming::Response { id, result });
                                }
                            }
                            request => put(&connection, id, request, &answers)?,
                        },
                        // Through its session, so it follows the prompt it stops.
                        Outgoing::Notify(ClientNotification::CancelNotification(cancel)) => {
                            if let Some(prompts) = &prompts {
                                let _ = prompts.unbounded_send(ToSession::Cancel(cancel));
                            }
                        }
                        Outgoing::Notify(_) => {}
                        // As a cancel goes: in the order the chat sent them.
                        Outgoing::Answer(id, answer) => {
                            if let Some(prompts) = &prompts {
                                let _ = prompts.unbounded_send(ToSession::Answer(id, answer));
                            }
                        }
                    }
                }
            });
        if let Err(why) = runtime.block_on(held) {
            debug!(code = i32::from(why.code), "the agent's connection ended");
        }
        gone.store(true, Ordering::SeqCst);
        if !closed.swap(true, Ordering::SeqCst) {
            sink(Incoming::Closed);
        }
    }
}

/// Sends `request`, one that opens no session and is no prompt, and has its
/// answer said as the response to `id`.
fn put(
    connection: &ConnectionTo<agent_client_protocol::Agent>,
    id: u64,
    request: ClientRequest,
    sink: &Sink,
) -> Result<(), agent_client_protocol::Error> {
    let sink = Arc::clone(sink);
    let said = move |result: Result<Answer, agent_client_protocol::Error>| {
        match result {
            Err(lost) if lost_with_the_agent(&lost) => {}
            result => sink(Incoming::Response {
                id,
                result: result.map_err(RpcError::from),
            }),
        }
        Ok(())
    };
    match request {
        ClientRequest::InitializeRequest(request) => connection
            .send_request(request)
            .on_receiving_result(async move |result| {
                said(result.map(|started| Answer::Started(Box::new(started))))
            }),
        ClientRequest::SetSessionConfigOptionRequest(request) => connection
            .send_request(request)
            .on_receiving_result(async move |result| {
                said(result.map(|set| Answer::Options(set.config_options)))
            }),
        ClientRequest::SetSessionModeRequest(request) => connection
            .send_request(request)
            .on_receiving_result(async move |result| said(result.map(|_| Answer::ModeSet))),
        ClientRequest::AuthStatusRequest(request) => connection
            .send_request(request)
            .on_receiving_result(async move |result| {
                said(result.map(|status| Answer::SignIn(status.state)))
            }),
        ClientRequest::SessionOptionsRequest(request) => connection
            .send_request(request)
            .on_receiving_result(async move |result| {
                said(result.map(|offers| Answer::Offers(Box::new(offers))))
            }),
        _ => said(Err(agent_client_protocol::Error::method_not_found())),
    }
}

/// What reaches the connection outside a session: the agent's word on its
/// sign-in is kept, and a message for a session waits for that session.
fn outside(
    dispatch: Dispatch,
    sink: &Sink,
    open: bool,
) -> Result<Handled<Dispatch>, agent_client_protocol::Error> {
    let sessions = |message: &agent_client_protocol::UntypedMessage| {
        message.params().get("sessionId").is_some()
    };
    match dispatch {
        Dispatch::Notification(message) if sessions(&message) && open => Ok(Handled::No {
            message: Dispatch::Notification(message),
            retry: true,
        }),
        // What an agent says of a session before it has opened it is kept.
        Dispatch::Notification(message) if sessions(&message) => {
            update(message, sink);
            Ok(Handled::Yes)
        }
        Dispatch::Request(message, responder) if sessions(&message) => Ok(Handled::No {
            message: Dispatch::Request(message, responder),
            retry: true,
        }),
        Dispatch::Notification(message) => {
            let (method, params) = message.into_parts();
            if method == protocol::CLIENT_METHOD_NAMES.auth_status_update
                && let Ok(said) = protocol::AuthStatusUpdateNotification::deserialize(params)
            {
                sink(Incoming::SignIn(said.state));
            } else {
                debug!(method, "a notification this client does not read, skipped");
            }
            Ok(Handled::Yes)
        }
        Dispatch::Request(message, responder) => {
            debug!(
                method = message.method(),
                "a request this client does not serve"
            );
            responder.respond_with_error(agent_client_protocol::Error::method_not_found())?;
            Ok(Handled::Yes)
        }
        Dispatch::Response(result, router) => {
            router.route_with_result(result)?;
            Ok(Handled::Yes)
        }
    }
}

/// What the connection hands the session to send, in order.
enum ToSession {
    Prompt(u64, protocol::PromptRequest),
    Cancel(protocol::CancelNotification),
    /// The answer to the agent's permission request of that id.
    Answer(Value, protocol::RequestPermissionResponse),
}

/// The agent's session, the SDK's, and where what it says goes.
struct Session {
    sink: Sink,
    asks: Asks,
    /// Set once the session is open, and what it says comes through it.
    open: Arc<AtomicBool>,
}

impl Session {
    /// Opens the session, says its opening as the response to `id`, then
    /// passes on what the agent says in it and sends it each prompt.
    async fn hold(
        self,
        id: u64,
        opening: agent_client_protocol::v1::SessionBuilder<agent_client_protocol::Agent>,
        mut prompts: UnboundedReceiver<ToSession>,
    ) -> Result<(), agent_client_protocol::Error> {
        let mut session = match opening.block_task().start_session().await {
            Ok(setup) => {
                self.open.store(true, Ordering::SeqCst);
                let result = Ok(Answer::Opened(Box::new(setup.response)));
                (self.sink)(Incoming::Response { id, result });
                setup.session
            }
            Err(lost) if lost_with_the_agent(&lost) => return Ok(()),
            Err(refusal) => {
                let result = Err(RpcError::from(refusal));
                (self.sink)(Incoming::Response { id, result });
                return Ok(());
            }
        };
        // The prompts sent and not yet answered, oldest first.
        let mut turns = std::collections::VecDeque::new();
        loop {
            let next = {
                let said = Box::pin(session.read_update());
                match futures::future::select(prompts.next(), said).await {
                    futures::future::Either::Left((prompt, _)) => Err(prompt),
                    futures::future::Either::Right((said, _)) => Ok(said),
                }
            };
            match next {
                Err(Some(ToSession::Prompt(id, prompt))) => {
                    turns.push_back(id);
                    session.send_prompt_blocks(prompt.prompt)?;
                }
                Err(Some(ToSession::Cancel(cancel))) => {
                    session.connection().send_notification(cancel)?;
                }
                Err(Some(ToSession::Answer(id, answer))) => {
                    let asked = self.asks.lock().ok();
                    if let Some(responder) = asked.and_then(|mut asks| asks.remove(&id.to_string()))
                    {
                        responder.respond(answer)?;
                    }
                }
                Ok(Ok(SessionMessage::Message(said))) => self.said(said)?,
                Ok(Ok(SessionMessage::PromptResponse(turn))) => {
                    let Some(id) = turns.pop_front() else {
                        continue;
                    };
                    match turn {
                        Err(lost) if lost_with_the_agent(&lost) => {}
                        turn => (self.sink)(Incoming::Response {
                            id,
                            result: turn.map(Answer::Turn).map_err(RpcError::from),
                        }),
                    }
                }
                Err(None) | Ok(_) => return Ok(()),
            }
        }
    }

    /// One thing the agent said in the session, read as the protocol types
    /// it: what the types do not take is skipped, or refused if it asks.
    fn said(
        &self,
        said: agent_client_protocol::v1::Dispatch,
    ) -> Result<(), agent_client_protocol::Error> {
        match said {
            Dispatch::Notification(message) => update(message, &self.sink),
            Dispatch::Request(message, responder) => {
                let id = serde_json::to_value(responder.raw_id())?;
                let (method, params) = message.into_parts();
                if method != PERMISSION {
                    debug!(method, "a request this client does not serve");
                    return responder
                        .respond_with_error(agent_client_protocol::Error::method_not_found());
                }
                match protocol::RequestPermissionRequest::deserialize(params) {
                    Ok(request) => {
                        if let Ok(mut asks) = self.asks.lock() {
                            asks.insert(id.to_string(), responder.cast());
                        }
                        let request = Box::new(request);
                        (self.sink)(Incoming::Permission { id, request });
                    }
                    Err(_) => responder
                        .respond_with_error(agent_client_protocol::Error::invalid_params())?,
                }
            }
            Dispatch::Response(result, router) => router.route_with_result(result)?,
        }
        Ok(())
    }
}

/// A session's notification, read as the protocol types it: what the types
/// do not take is skipped.
fn update(message: agent_client_protocol::UntypedMessage, sink: &Sink) {
    let (method, params) = message.into_parts();
    match protocol::SessionNotification::deserialize(params) {
        Ok(notification) if method == UPDATE => {
            sink(Incoming::Update(Box::new(notification.update)));
        }
        _ => debug!(method, "a notification this client does not read, skipped"),
    }
}

/// Whether a request failed because the agent's connection ended, which
/// `Closed` says, not a response.
fn lost_with_the_agent(error: &agent_client_protocol::Error) -> bool {
    agent_client_protocol::is_incoming_transport_closed(error)
        || agent_client_protocol::is_connection_terminated(error)
}

/// The version of the protocol this client speaks.
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V1;

/// The notification an agent sends as its turn goes on.
pub const UPDATE: &str = protocol::CLIENT_METHOD_NAMES.session_update;

/// An agent's request for leave to do something.
pub const PERMISSION: &str = protocol::CLIENT_METHOD_NAMES.session_request_permission;

/// `initialize`, which claims no capability: an agent reads and writes its
/// files and runs its commands itself.
pub fn initialize() -> ClientRequest {
    let client = protocol::Implementation::new("telmoni", env!("CARGO_PKG_VERSION"));
    ClientRequest::InitializeRequest(
        protocol::InitializeRequest::new(PROTOCOL_VERSION).client_info(client),
    )
}

/// An agent's answer to `initialize`, which the SDK takes only on this
/// client's version of the protocol.
pub fn started(answer: Answer) -> Result<Box<protocol::InitializeResponse>> {
    match answer {
        Answer::Started(started) => Ok(started),
        _ => bail!("the agent did not answer initialize"),
    }
}

/// An agent's answer to `session/new`.
pub fn opened(answer: Answer) -> Result<Box<protocol::NewSessionResponse>> {
    match answer {
        Answer::Opened(opened) => Ok(opened),
        _ => bail!("the agent opened no session"),
    }
}

/// `session/new` in `cwd`, with no tool server of this client's.
pub fn new_session(cwd: &Path) -> ClientRequest {
    new_session_with_servers(cwd, Vec::new())
}

/// Passes the editor's configured tool servers to each agent working in its thread.
pub(crate) fn new_session_with_servers(
    cwd: &Path,
    servers: Vec<protocol::McpServer>,
) -> ClientRequest {
    ClientRequest::NewSessionRequest(protocol::NewSessionRequest::new(cwd).mcp_servers(servers))
}

/// `session/prompt`: `parts` to `session`, each a text of its own.
pub fn prompt<'a>(session: &str, parts: impl IntoIterator<Item = &'a str>) -> ClientRequest {
    prompt_blocks(
        session,
        parts
            .into_iter()
            .map(protocol::ContentBlock::from)
            .collect(),
    )
}

/// Keeps the content blocks supplied by an editor intact on the way to the agent.
pub(crate) fn prompt_blocks(session: &str, parts: Vec<protocol::ContentBlock>) -> ClientRequest {
    ClientRequest::PromptRequest(protocol::PromptRequest::new(
        protocol::SessionId::new(session),
        parts,
    ))
}

/// `session/cancel`: the turn under way in `session` is to stop.
pub fn cancel(session: &str) -> ClientNotification {
    ClientNotification::CancelNotification(protocol::CancelNotification::new(
        protocol::SessionId::new(session),
    ))
}

/// `session/set_config_option`: `value` for `option` in `session`, its
/// model among them.
pub fn set_option(session: &str, option: &str, value: &str) -> ClientRequest {
    ClientRequest::SetSessionConfigOptionRequest(protocol::SetSessionConfigOptionRequest::new(
        protocol::SessionId::new(session),
        protocol::SessionConfigId::new(option),
        value,
    ))
}

/// `session/set_mode`: how a session's mode is changed where no option
/// holds its modes.
pub fn set_mode(session: &str, mode: &str) -> ClientRequest {
    ClientRequest::SetSessionModeRequest(protocol::SetSessionModeRequest::new(
        protocol::SessionId::new(session),
        protocol::SessionModeId::new(mode),
    ))
}

/// The answer to a permission request that picks its option `option`.
pub fn selected(option: &str) -> protocol::RequestPermissionResponse {
    let picked =
        protocol::SelectedPermissionOutcome::new(protocol::PermissionOptionId::new(option));
    protocol::RequestPermissionResponse::new(protocol::RequestPermissionOutcome::Selected(picked))
}

/// The answer to a permission request nobody will answer.
pub fn cancelled() -> protocol::RequestPermissionResponse {
    protocol::RequestPermissionResponse::new(protocol::RequestPermissionOutcome::Cancelled)
}

/// A turn's end, from the answer to its prompt.
pub(crate) fn turn(result: Result<Answer, RpcError>) -> Result<protocol::PromptResponse, RpcError> {
    match result? {
        Answer::Turn(turn) => Ok(turn),
        _ => Err(RpcError::ours(
            "the agent answered something else than its turn",
        )),
    }
}

/// Why a turn ended, as the protocol names it.
pub(crate) fn stopped(reason: protocol::StopReason) -> &'static str {
    match reason {
        protocol::StopReason::EndTurn => "end_turn",
        protocol::StopReason::MaxTokens => "max_tokens",
        protocol::StopReason::MaxTurnRequests => "max_turn_requests",
        protocol::StopReason::Refusal => "refusal",
        protocol::StopReason::Cancelled => "cancelled",
        _ => "other",
    }
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// What an agent calls itself in `started`, its answer to `initialize`.
pub(crate) fn called(started: &protocol::InitializeResponse) -> String {
    let named = started
        .agent_info
        .as_ref()
        .map(|info| info.title.as_deref().unwrap_or(&info.name));
    printable(named.unwrap_or("Agent"))
}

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

/// One of the things an agent offers a choice among: a model, or a mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub name: String,
    /// What the agent says it is, when it says.
    pub about: Option<String>,
}

/// What an agent offers one choice among, and which is chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub current: String,
    pub choices: Vec<Choice>,
}

impl Offer {
    /// The name of the choice `id`, else the id itself.
    pub fn name<'a>(&'a self, id: &'a str) -> &'a str {
        self.choices
            .iter()
            .find(|choice| choice.id == id)
            .map_or(id, |choice| choice.name.as_str())
    }

    /// The name of the current choice.
    pub fn current_name(&self) -> &str {
        self.name(&self.current)
    }
}

/// The models among a session's `options`: the selector in the category
/// `model`, with its id, which a change of model names.
pub fn models(options: &[protocol::SessionConfigOption]) -> Option<(String, Offer)> {
    selector(options, &protocol::SessionConfigOptionCategory::Model)
}

/// The modes among a session's `options`, where it offers them as an
/// option: the selector in the category `mode`, with its id.
pub fn mode_option(options: &[protocol::SessionConfigOption]) -> Option<(String, Offer)> {
    selector(options, &protocol::SessionConfigOptionCategory::Mode)
}

/// The selector in `category` among `options`, with its id.
fn selector(
    options: &[protocol::SessionConfigOption],
    category: &protocol::SessionConfigOptionCategory,
) -> Option<(String, Offer)> {
    let (option, select) = options.iter().find_map(|option| match &option.kind {
        protocol::SessionConfigKind::Select(select)
            if option.category.as_ref() == Some(category) =>
        {
            Some((option, select))
        }
        _ => None,
    })?;
    let choice = |one: &protocol::SessionConfigSelectOption| Choice {
        id: one.value.to_string(),
        name: one.name.clone(),
        about: one.description.clone(),
    };
    let choices = match &select.options {
        protocol::SessionConfigSelectOptions::Ungrouped(all) => all.iter().map(choice).collect(),
        protocol::SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| group.options.iter().map(choice))
            .collect(),
        _ => Vec::new(),
    };
    let offer = Offer {
        current: select.current_value.to_string(),
        choices,
    };
    Some((option.id.to_string(), offer))
}

/// The modes in `state`, a session's `modes`.
pub fn modes(state: &protocol::SessionModeState) -> Offer {
    let choices = state
        .available_modes
        .iter()
        .map(|mode| Choice {
            id: mode.id.to_string(),
            name: mode.name.clone(),
            about: mode.description.clone(),
        })
        .collect();
    Offer {
        current: state.current_mode_id.to_string(),
        choices,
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
    let (sender, heard) = channel();
    let mut agent = Agent::start(command, args, cwd, watch, move |message| {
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
    std::thread::scope(|scope| {
        let asking: Vec<_> = agents
            .into_iter()
            .map(|(command, args)| scope.spawn(move || ask(command, args, cwd, watch, patience)))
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
                modes_said = offers.modes.as_ref().map(modes);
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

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

    /// An answer to `initialize` is read with all it leaves out or gets wrong but the version.
    #[test]
    fn an_answer_to_initialize_needs_only_its_version() {
        let read = |said: Value| protocol::InitializeResponse::deserialize(said);
        let bare = read(json!({ "protocolVersion": 1 })).unwrap();
        assert_eq!(called(&bare), "Agent");
        assert!(bare.agent_capabilities.auth.status.is_none());

        let odd = read(json!({
            "protocolVersion": 1,
            "agentInfo": { "name": "fake" },
            "agentCapabilities": { "auth": { "status": true },
                "sessionCapabilities": { "options": {} } },
            "authMethods": "none",
        }))
        .unwrap();
        // An agent that names itself with no version has not named itself.
        assert_eq!(called(&odd), "Agent");
        assert!(odd.agent_capabilities.auth.status.is_none());
        let offers = &odd.agent_capabilities.session_capabilities.options;
        assert!(offers.is_some());

        let named = json!({ "name": "fake", "title": "Fake", "version": "2" });
        let named = read(json!({ "protocolVersion": 1, "agentInfo": named })).unwrap();
        assert_eq!(called(&named), "Fake");
        assert!(read(json!({})).is_err());
    }
}
