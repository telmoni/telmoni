//! Open a terminal chat or an ACP editor thread with the chosen agents, resume a chat or forget it.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};

use anyhow::{Result, bail};
use clap::Args;

use crate::acp::{Agent, protocol, text};
use crate::agents::{Roots, scan, sign_in_with};
use crate::auth::storage::{io_step, private_dir, private_file};
use crate::chat::{Event, Gone, Other, Place, Stopped, Terminal, now, record_lines, run, some};
use crate::commands::agent::{ADD_ONE, asked};
use crate::config::Config;
use crate::transport::{clipped, printable};

/// Arguments for `telmoni chat`.
#[derive(Debug, Args, Default)]
pub struct ChatArgs {
    /// The agent to start with; defaults to the first one you added.
    #[arg(long, value_name = "ID")]
    pub agent: Option<String>,
}

/// What `main` hands a chat from the edge: the folder it runs in, this
/// binary for the process that watches an agent, the events' two ends,
/// whether a person is at the terminal, whether it takes colour, the
/// folder chats are recorded in, and the files evaluations and memories are.
#[derive(Debug)]
pub struct Edge<'a> {
    pub cwd: &'a Path,
    pub binary: Option<&'a Path>,
    pub sender: Sender<Event>,
    pub events: Receiver<Event>,
    pub at_terminal: bool,
    pub git_environment: Vec<(&'static str, std::ffi::OsString)>,
    pub editor_active: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub colour: bool,
    pub chats: Option<PathBuf>,
    pub evaluations: Option<PathBuf>,
    pub memories: Option<PathBuf>,
}

/// Executes `telmoni chat`: starts the chosen agent, and any other the
/// person names, and chats until the input ends, then stops them.
pub fn execute(args: ChatArgs, roots: &Roots, config: &Config, edge: Edge<'_>) -> Result<()> {
    let record = edge
        .chats
        .as_ref()
        .map(|dir| record_of(dir, &format!("{}-{}", now(), std::process::id())));
    hold(
        args.agent.as_deref(),
        roots,
        config,
        edge,
        record,
        false,
        &mut None,
    )
}

/// Runs an ACP editor connection, keeping each thread's agents and chat record together.
pub async fn acp(
    input: impl std::io::Read + Send + 'static,
    output: impl std::io::Write + Send + 'static,
    roots: Roots,
    config: Config,
    binary: Option<PathBuf>,
    (chats, memories): (PathBuf, PathBuf),
    git_environment: Vec<(&'static str, std::ffi::OsString)>,
) -> Result<()> {
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    };

    let next = AtomicU64::new(1);
    let (alive, stopped) = mpsc::channel::<()>();
    let served = crate::acp_editor::serve(input, output, move |request, notify| {
        let roots = roots.clone();
        let config = config.clone();
        let binary = binary.clone();
        let git_environment = git_environment.clone();
        let memories = memories.clone();
        let alive = alive.clone();
        let number = next.fetch_add(1, Ordering::Relaxed);
        let record = record_of(
            &chats,
            &format!("{}-{}-{number}", now(), std::process::id()),
        );
        let (sender, events) = mpsc::channel();
        let (ready, opened) = futures::channel::oneshot::channel();
        let edge_input = sender.clone();
        std::thread::Builder::new().spawn(move || {
            let _alive = alive;
            // session/close acknowledges the worker only after hold releases the record lock.
            let _closing = notify.clone();
            let cwd = request.cwd.clone();
            let mut editor = Some(EditorSession {
                request,
                ready,
                notify,
            });
            let edge = Edge {
                cwd: &cwd,
                binary: binary.as_deref(),
                sender: edge_input,
                events,
                at_terminal: false,
                git_environment,
                editor_active: None,
                colour: false,
                chats: None,
                evaluations: None,
                memories: Some(memories),
            };
            if let Err(error) = hold(
                None,
                &roots,
                &config,
                edge,
                Some(record),
                false,
                &mut editor,
            ) && let Some(editor) = editor
            {
                let _ = editor.ready.send(Err(error));
            }
        })?;
        Ok((sender, opened))
    })
    .await;
    // Let the session owners stop their agents and release their chat locks before exiting.
    let _ = stopped.recv();
    served
}

struct EditorSession {
    request: protocol::NewSessionRequest,
    ready: futures::channel::oneshot::Sender<Result<Vec<protocol::SessionConfigOption>>>,
    notify: crate::acp_editor::Notify,
}

/// Arguments for `telmoni resume`.
#[derive(Debug, Args, Default)]
pub struct ResumeArgs {
    /// The chat to reopen, as `telmoni resume` lists it; none lists them.
    pub chat: Option<String>,
    /// The agent to reopen it with; defaults to the last one that worked in it.
    #[arg(long, value_name = "ID")]
    pub agent: Option<String>,
}

/// Executes `telmoni resume`: lists the chats held in this folder, newest
/// first, or reopens the one named.
pub fn resume(args: ResumeArgs, roots: &Roots, config: &Config, edge: Edge<'_>) -> Result<()> {
    let Some(dir) = edge.chats.clone() else {
        bail!("no folder of chats");
    };
    let Some(chat) = args.chat else {
        let listed = held_here(&dir, edge.cwd);
        if listed.is_empty() {
            say!("No chats held in this folder yet: telmoni chat starts one");
            return Ok(());
        }
        say!("Chats held in this folder, newest first");
        let at = now();
        for held in &listed {
            let turns = some(held.turns, "message");
            say!(
                "  {}  {}  {turns}  {}  {}",
                held.id,
                ago(at.saturating_sub(held.started)),
                held.agents.join(", "),
                held.first
            );
        }
        say!("telmoni resume <CHAT> reopens one; telmoni forget <CHAT> deletes one");
        return Ok(());
    };
    let path = chat_file(&dir, &chat)?;
    if !path.is_file() {
        bail!("`{}` {NOT_HELD}", printable(&chat));
    }
    let _lock = lock_chat(&path)?;
    let Some(held) = summary(&path) else {
        bail!("`{}` {NOT_HELD}", printable(&chat));
    };
    if held.cwd.as_deref() != Some(edge.cwd) {
        bail!("reopen this chat from the folder where it started");
    }
    if args.agent.is_none()
        && let Some(id) = &held.last_agent
        && !config.agents.contains(id)
    {
        bail!(
            "the last working agent `{}` is unavailable; choose an added agent with --agent",
            printable(id)
        );
    }
    hold(
        args.agent.as_deref().or(held.last_agent.as_deref()),
        roots,
        config,
        edge,
        Some(path),
        true,
        &mut None,
    )
}

/// Executes `telmoni forget <CHAT>`: deletes a chat's record, its
/// snapshots of the files and the copies its runs worked in. ⚠ What each
/// agent keeps of its own sessions is its own, and stays.
pub fn forget(chat: &str, chats: &Path) -> Result<()> {
    let path = chat_file(chats, chat)?;
    if !path.exists() {
        bail!("`{}` {NOT_HELD}", printable(chat));
    }
    let _lock = lock_chat(&path)?;
    let deleting = |path: &Path, why| io_step("deleting", path, why);
    // What is kept beside the record goes first: while any of it is left
    // the chat can be forgotten again.
    let runs = path.with_extension(RUNS);
    crate::chat::runs::delete(&runs).map_err(|why| deleting(&runs, why))?;
    let files = path.with_extension(SNAPSHOTS);
    if files.symlink_metadata().is_ok() {
        std::fs::remove_dir_all(&files).map_err(|why| deleting(&files, why))?;
    }
    std::fs::remove_file(&path).map_err(|why| deleting(&path, why))?;
    let lock = path.with_extension("lock");
    std::fs::remove_file(&lock).map_err(|why| deleting(&lock, why))?;
    say!("✓ Forgot {chat}; each agent's own record of its session is its own, and is kept");
    Ok(())
}

/// Holding a separate file keeps the JSON lines readable while the chat is open.
fn lock_chat(path: &Path) -> Result<std::fs::File> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no folder for this chat"))?;
    let mut options = private_file();
    options.read(true).write(true).create(true).truncate(false);
    let lock = path.with_extension("lock");
    // The step and the path are said here: the caller prints one line.
    let unlocked = |why: std::io::Error| {
        anyhow::anyhow!(
            "the chat's lock {} could not be taken: {why}",
            lock.display()
        )
    };
    private_dir(dir).map_err(unlocked)?;
    let file = options.open(&lock).map_err(unlocked)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => bail!("this chat is already open"),
        Err(std::fs::TryLockError::Error(err)) => Err(unlocked(err)),
    }
}

/// The file of the chat `chat` in `dir`. ⚠ The name comes from the command
/// line: only a name this CLI gives a chat is taken, so no path leads out.
fn chat_file(dir: &Path, chat: &str) -> Result<PathBuf> {
    let named = !chat.is_empty()
        && chat.len() <= 40
        && chat
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'-');
    if !named {
        bail!("a chat is named by digits and a hyphen, as telmoni resume lists it");
    }
    Ok(record_of(dir, chat))
}

/// Where the chat `chat` in `dir` is recorded.
pub(crate) fn record_of(dir: &Path, chat: &str) -> PathBuf {
    dir.join(format!("{chat}.jsonl"))
}

/// A chat as `resume` lists it.
struct Held {
    id: String,
    started: u64,
    turns: usize,
    /// The names of the agents that worked in it, in order.
    agents: Vec<String>,
    /// The person's first message, in a line.
    first: String,
    last_agent: Option<String>,
    cwd: Option<PathBuf>,
}

/// The chats in `dir` held in `cwd`, newest first.
fn held_here(dir: &Path, cwd: &Path) -> Vec<Held> {
    let mut found: Vec<Held> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| summary(&entry.path()))
        .filter(|held| held.cwd.as_deref() == Some(cwd))
        .collect();
    found.sort_by(|a, b| b.started.cmp(&a.started).then(b.id.cmp(&a.id)));
    found
}

/// What the record at `path` says of its chat; none when it is no record.
fn summary(path: &Path) -> Option<Held> {
    if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
        return None;
    }
    let id = path.file_stem()?.to_str()?.to_owned();
    let read = std::fs::read(path).ok()?;
    let end = read.iter().rposition(|&b| b == b'\n')?;
    let lines = record_lines(&String::from_utf8_lossy(read.get(..end)?));
    let opening = lines.first()?;
    let field = |line: &serde_json::Value, key: &str| text(line, key).map(str::to_owned);
    let mut held = Held {
        id,
        started: opening.get("started")?.as_u64()?,
        turns: 0,
        agents: Vec::new(),
        first: String::new(),
        last_agent: None,
        cwd: field(opening, "cwd").map(PathBuf::from),
    };
    for line in &lines {
        if held.last_agent.is_none() {
            held.last_agent = field(line, "agent");
        }
        if let Some(name) = field(line, "name")
            && field(line, "agent").is_some()
            && !held.agents.contains(&printable(&name))
        {
            held.agents.push(printable(&name));
        }
        if let Some(active) = field(line, "working") {
            held.last_agent = Some(active);
        }
        match field(line, "by").as_deref() {
            // What a check found was sent for the person, not typed by them.
            Some("developer") if line.get("told").is_some() => {}
            Some("developer") => {
                held.turns += 1;
                if held.first.is_empty() {
                    let text = field(line, "text").unwrap_or_default();
                    let text = crate::chat::board::first_line(&text);
                    held.first = clipped(&text);
                }
            }
            Some(by) if line.get("working").is_none() => held.last_agent = Some(by.to_owned()),
            Some(_) => {}
            None => {}
        }
    }
    Some(held)
}

/// How long ago, in its largest unit.
pub(super) fn ago(seconds: u64) -> String {
    match seconds {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{}m ago", seconds / 60),
        3_600..86_400 => format!("{}h ago", seconds / 3_600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

/// Holds a chat, recorded at `record`, starting with the agent `wanted`, or
/// the first the person added.
fn hold(
    wanted: Option<&str>,
    roots: &Roots,
    config: &Config,
    edge: Edge<'_>,
    record: Option<PathBuf>,
    reopened: bool,
    editor_session: &mut Option<EditorSession>,
) -> Result<()> {
    // The protocol and a chat's record both name the folder as text.
    if edge.cwd.to_str().is_none() {
        bail!("this folder's name is not UTF-8, so it cannot be named to an agent");
    }
    let id = chosen(wanted, config)?;
    let all = scan(roots, &config.agent_commands);
    let here = |added: &str| all.iter().find(|agent| agent.id == added);
    if here(id).is_none() {
        return Err(no_longer_found(id));
    }
    let rest: Vec<String> = config
        .agents
        .iter()
        .filter(|added| *added != id)
        .cloned()
        .collect();
    let others = || others_asked(&rest, &all, &edge);
    let sender = &edge.sender;
    let start = |wanted: &str, slot: usize| started(here(wanted), slot, &edge);
    let _lock = locked(record.as_deref(), reopened)?;
    let review = |id: &str, number: usize, question: String| {
        let found = here(id).ok_or_else(|| anyhow::anyhow!(GONE))?;
        Ok(reviewer(
            found,
            (edge.cwd, edge.binary),
            &edge.git_environment,
            number,
            question,
            sender.clone(),
        ))
    };
    let begin = |start: crate::chat::runs::Start| {
        let found = here(&start.agent).ok_or_else(|| anyhow::anyhow!(GONE))?;
        Ok(run_begun(found, start, &edge))
    };
    let test = |start: crate::chat::testing::Start| {
        Ok(crate::chat::testing::Worker::start(
            start,
            sender.clone(),
            crate::acp::tests_apart,
            crate::acp::checkout_view,
        ))
    };
    let first = start(id, 0)?;
    let place = Place {
        cwd: edge.cwd,
        first: id,
        agents: config
            .agents
            .iter()
            .filter_map(|added| here(added))
            .map(|agent| (agent.id.clone(), agent.name.clone()))
            .collect(),
        others: &others,
        start: &start,
        review: &review,
        run: &begin,
        view: &crate::acp::checkout_view,
        test: &test,
        runs: record.as_ref().map(|record| record.with_extension(RUNS)),
        evaluations: edge.evaluations.clone(),
        memories: edge.memories.clone(),
        files: record.as_ref().map(|record| {
            (
                record.with_extension(SNAPSHOTS),
                edge.git_environment.clone(),
            )
        }),
        record,
    };
    if let Some(editor) = editor_session.take() {
        return crate::chat::acp_editor::run(
            first,
            &edge.events,
            place,
            editor.ready,
            editor.notify,
            sender.clone(),
            editor.request,
        );
    }
    ended(at_the_terminal(first, &edge, place), id, &all)
}

/// The agent a chat starts with: the one asked for, or the first added.
fn chosen<'a>(wanted: Option<&'a str>, config: &'a Config) -> Result<&'a str> {
    match wanted.or(config.agents.first().map(String::as_str)) {
        Some(id) if config.agents.iter().any(|added| added == id) => Ok(id),
        Some(id) => bail!(
            "`{}` is not one of your agents: telmoni agent add {} adds it",
            printable(id),
            printable(id)
        ),
        None => bail!("no agent to chat with: {ADD_ONE}"),
    }
}

/// The person's other agents, asked here, where a chat with one would be.
fn others_asked(rest: &[String], all: &[crate::agents::Agent], edge: &Edge<'_>) -> Vec<Other> {
    asked(rest, all, edge.cwd, edge.binary)
        .into_iter()
        .map(|listed| match listed.agent {
            Some((agent, said)) => Other {
                id: agent.id.clone(),
                name: agent.name.clone(),
                said,
                sign_in_with: sign_in_with(&agent.id),
            },
            None => Other {
                id: listed.id.to_owned(),
                name: listed.id.to_owned(),
                said: Err(GONE.to_owned()),
                sign_in_with: None,
            },
        })
        .collect()
}

/// Starts `found` as the chat's agent at `slot`, if it is still on this machine.
fn started(found: Option<&crate::agents::Agent>, slot: usize, edge: &Edge<'_>) -> Result<Agent> {
    let Some(found) = found else {
        bail!(GONE);
    };
    let sender = edge.sender.clone();
    Agent::start(
        &found.command,
        &found.args,
        edge.cwd,
        edge.binary,
        move |message| {
            // The chat has ended when nothing receives.
            let _ = sender.send(Event::Agent(slot, message));
        },
    )
}

/// A new chat's lock, taken before its record is made: none for a chat
/// reopened or not recorded.
fn locked(record: Option<&Path>, reopened: bool) -> Result<Option<std::fs::File>> {
    let Some(path) = record.filter(|_| !reopened) else {
        return Ok(None);
    };
    let lock = lock_chat(path)?;
    if path.exists() {
        bail!("a chat with that name already exists; start the chat again");
    }
    Ok(Some(lock))
}

/// A run by `found`, started on a thread of its own.
fn run_begun(
    found: &crate::agents::Agent,
    start: crate::chat::runs::Start,
    edge: &Edge<'_>,
) -> crate::chat::runs::Worker {
    let command = found.command.clone();
    let args = found.args.clone();
    let watch = edge.binary.map(Path::to_owned);
    crate::chat::runs::Worker::start(
        start,
        edge.sender.clone(),
        move |tree, within, _cancelled, sink| {
            Agent::apart(&command, &args, (tree, within), watch.as_deref(), sink)
        },
        crate::acp::checkout_view,
    )
}

/// Holds the chat at the terminal, through the line editor where a person
/// is at one.
fn at_the_terminal(first: Agent, edge: &Edge<'_>, place: Place<'_>) -> Result<()> {
    #[cfg(unix)]
    let mut editor = edge
        .editor_active
        .clone()
        .map(|active| crate::editor::Input::start(edge.sender.clone(), active, edge.colour))
        .transpose()?;
    #[cfg(not(unix))]
    let editor: Option<()> = None;
    match editor {
        #[cfg(unix)]
        Some((ref input, ref mut out, ref mut hint)) => run(
            first,
            &edge.events,
            out,
            Some(Terminal {
                hint,
                prompt: Some(&mut |q| input.question(q)),
                names: Some(&mut |names| input.names(names)),
                board: Some(&mut |frame| input.board(frame)),
                settle: SETTLE,
                colour: edge.colour,
            }),
            place,
        ),
        _ => run(
            first,
            &edge.events,
            &mut std::io::stdout().lock(),
            edge.at_terminal.then_some(Terminal {
                hint: &mut std::io::stderr(),
                prompt: None,
                names: None,
                board: None,
                settle: SETTLE,
                colour: edge.colour,
            }),
            place,
        ),
    }
}

/// How the chat that started with `id` ended, as the person is told it.
fn ended(held: Result<()>, id: &str, all: &[crate::agents::Agent]) -> Result<()> {
    match held {
        // A reader that has gone, as `head` does, ends the chat quietly.
        Err(err)
            if err
                .downcast_ref::<std::io::Error>()
                .is_some_and(|err| err.kind() == std::io::ErrorKind::BrokenPipe) =>
        {
            Ok(())
        }
        // An agent's own log is not shown, since it may hold anything.
        Err(err) if err.is::<Stopped>() || err.is::<Gone>() => {
            let stopped = err
                .downcast_ref::<Stopped>()
                .map_or(id, |stopped| stopped.id.as_str());
            let Some(found) = all.iter().find(|agent| agent.id == stopped) else {
                return Err(err);
            };
            bail!(
                "{err}: to see why, run it yourself: {}",
                found.command_line()
            )
        }
        held => held,
    }
}

/// Why an agent added is not started.
const GONE: &str = "it is no longer found on this machine";

/// A review by `found`, numbered `number` and asked `question`, of a copy
/// of the files in `cwd`, its watcher `binary`.
pub(crate) fn reviewer(
    found: &crate::agents::Agent,
    (cwd, binary): (&Path, Option<&Path>),
    git_environment: &[(&'static str, std::ffi::OsString)],
    number: usize,
    question: String,
    sender: Sender<Event>,
) -> crate::chat::reviews::Worker {
    let (command, args) = (found.command.clone(), found.args.clone());
    let (cwd, watch) = (cwd.to_owned(), binary.map(Path::to_owned));
    let git_environment = git_environment.to_vec();
    crate::chat::reviews::Worker::start(number, question, sender, move |cancelled, sink| {
        Agent::review(
            &command,
            &args,
            &cwd,
            watch.as_deref(),
            &git_environment,
            cancelled,
            sink,
        )
    })
}

/// Why the added agent `id` cannot be started.
pub(crate) fn no_longer_found(id: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "`{}` is no longer found on this machine: telmoni agent scan shows what is",
        printable(id)
    )
}

/// What ends the name of the folder a chat's snapshots of the files are
/// kept in, beside its record.
const SNAPSHOTS: &str = "files";

/// What ends the name of the folder a chat's runs each have a copy of the
/// repository in, beside its record.
pub(crate) const RUNS: &str = "runs";

/// What a chat named that has no record is told.
const NOT_HELD: &str = "is no chat of yours: telmoni resume lists them";

/// How long a permission request is on the screen before a line may answer
/// it: less than a person takes to read one and press a key.
pub(crate) const SETTLE: std::time::Duration = std::time::Duration::from_millis(400);
