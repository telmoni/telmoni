//! `telmoni chat`: a chat with the agents the person added, starting with
//! one of them; and `resume` and `forget`, for the chats already held.

use std::cell::Cell;
use std::ffi::OsStr;
use std::io::{BufRead as _, IsTerminal as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};

use telmoni::acp::Process;
use telmoni::agents::{Roots, by_program, scan};
use telmoni::chat::{
    EDITED, Event, Other, Place, Stopped, Terminal, WRITTEN_AS, blank, erase, finish, from_person,
    now, record_rows, run, unshare,
};
use telmoni::text::{cut_to, printable};
use telmoni::tui::terminal;

use super::agent::{asked, command_line};
use super::tell;
use crate::settings::{self, Settings};

/// What a chat is held with: the folder it runs in, this program for the
/// process that keeps an agent, the events' two ends, whether a person types
/// to it, whether they would see what it asks and whether that takes colour,
/// where agents are looked for, the ones added, and the folder chats are
/// recorded in.
struct Edge {
    cwd: PathBuf,
    binary: Option<PathBuf>,
    sender: Sender<Event>,
    events: Receiver<Event>,
    at_terminal: bool,
    seen: bool,
    colour: bool,
    git_environment: Vec<(&'static str, std::ffi::OsString)>,
    roots: Roots,
    settings: Settings,
    chats: PathBuf,
    folders: PathBuf,
    shared: PathBuf,
}

impl Edge {
    fn here() -> Result<Self> {
        let directory = settings::directory()?;
        let (sender, events) = std::sync::mpsc::channel();
        let drawn = std::io::stderr().is_terminal();
        let colour = drawn && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
        Ok(Self {
            cwd: std::env::current_dir()?,
            binary: settings::this_program(),
            sender,
            events,
            at_terminal: std::io::stdin().is_terminal(),
            seen: drawn || one_pipe(),
            colour,
            git_environment: git_environment(),
            roots: settings::roots(&directory),
            settings: settings::load(&directory)?,
            chats: directory.join("chats"),
            folders: directory.join("folders"),
            shared: directory.join(SHARED),
        })
    }
}

/// Executes `telmoni chat`: starts the chosen agent, and any other the
/// person names, and chats until the input ends, then stops them.
pub fn execute(agent: Option<&String>, screen: bool) -> Result<()> {
    let edge = Edge::here()?;
    let record = edge
        .chats
        .join(format!("{}-{}.jsonl", now(), std::process::id()));
    hold(agent, edge, record, false, screen)
}

/// Executes `telmoni resume`: lists the chats held in this folder, newest
/// first, or reopens the one named.
pub fn resume(chat: Option<String>, agent: Option<&String>, screen: bool) -> Result<()> {
    let edge = Edge::here()?;
    let dir = edge.chats.clone();
    let Some(chat) = chat else {
        let listed = held_here(&dir, &edge.cwd);
        if listed.is_empty() {
            tell(format_args!(
                "No chats held in this folder yet: telmoni chat starts one"
            ))?;
            return Ok(());
        }
        tell(format_args!("Chats held in this folder, newest first"))?;
        let at = now();
        for held in &listed {
            let turns = match held.turns {
                1 => "1 message".to_owned(),
                n => format!("{n} messages"),
            };
            tell(format_args!(
                "  {}  {}  {turns}  {}  {}",
                held.id,
                ago(at.saturating_sub(held.started)),
                held.agents.join(", "),
                if held.newer { NEWER } else { &held.first }
            ))?;
        }
        tell(format_args!(
            "telmoni resume <CHAT> reopens one; telmoni forget <CHAT> deletes one"
        ))?;
        return Ok(());
    };
    let path = chat_file(&dir, &chat)?;
    if !path.is_file() {
        bail!("`{}` {NOT_HELD}", printable(&chat));
    }
    let _lock = lock_chat(&path)?;
    let read = std::fs::read(&path)
        .with_context(|| format!("could not read the chat's record {}", path.display()))?;
    let Some(held) = Held::of(&chat, &record_rows(&read).rows) else {
        bail!(
            "the start of the chat's record {} is missing or damaged, so the chat cannot be \
             reopened",
            path.display()
        );
    };
    if held.newer {
        bail!("`{chat}` was {NEWER}: this one cannot read all of it, and would lose the rest");
    }
    if held.cwd.as_deref() != Some(edge.cwd.as_path()) {
        bail!("reopen this chat from the folder where it started");
    }
    if agent.is_none()
        && let Some(id) = &held.last_agent
        && !edge.settings.agents.contains(id)
    {
        bail!(
            "the last working agent `{}` is unavailable; choose an added agent with --agent",
            printable(id)
        );
    }
    hold(agent.or(held.last_agent.as_ref()), edge, path, true, screen)
}

/// Executes `telmoni forget <CHAT>`: deletes a chat's record and its
/// snapshots of the files. ⚠ What each agent keeps of its own sessions is
/// its own, and stays.
pub fn forget(chat: &str) -> Result<()> {
    let directory = settings::directory()?;
    let path = chat_file(&directory.join("chats"), chat)?;
    if !path.exists() {
        bail!("`{}` {NOT_HELD}", printable(chat));
    }
    let _lock = lock_chat(&path)?;
    let read = std::fs::read(&path).unwrap_or_default();
    if Held::of(chat, &record_rows(&read).rows).is_some_and(|held| held.newer) {
        bail!("`{chat}` was {NEWER}: that one can say whether it holds what is nowhere else");
    }
    let files = path.with_extension(SNAPSHOTS);
    for line in finish(&path, &files, git_environment())? {
        tell(format_args!("({line})"))?;
    }
    let deleting =
        |path: &Path, why: std::io::Error| anyhow::anyhow!("deleting {}: {why}", path.display());
    // What is kept beside the record goes first: while any of it is left
    // the chat can be forgotten again.
    if files.symlink_metadata().is_ok() {
        std::fs::remove_dir_all(&files).map_err(|why| deleting(&files, why))?;
    }
    let shared = directory.join(SHARED);
    unshare(&shared, chat).map_err(|why| deleting(&shared, why))?;
    let edited = path.with_extension(EDITED);
    erase(&edited).map_err(|why| deleting(&edited, why))?;
    std::fs::remove_file(&path).map_err(|why| deleting(&path, why))?;
    std::fs::remove_file(path.with_extension("lock"))?;
    tell(format_args!(
        "✓ Forgot {chat}; each agent's own record of its session is its own, and is kept"
    ))?;
    Ok(())
}

/// Holding a separate file keeps the JSON lines readable while the chat is open.
fn lock_chat(path: &Path) -> Result<std::fs::File> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no folder for this chat"))?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let lock = path.with_extension("lock");
    // The step and the path are said here: the caller prints one line.
    let unlocked = |why: std::io::Error| {
        anyhow::anyhow!(
            "the chat's lock {} could not be taken: {why}",
            lock.display()
        )
    };
    telmoni::private_dir(dir).map_err(unlocked)?;
    let file = options.open(&lock).map_err(unlocked)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => bail!("this chat is already open"),
        Err(std::fs::TryLockError::Error(err)) => Err(unlocked(err)),
    }
}

/// A new chat's record, deleted as the chat ends if its agent never opened it:
/// there is nothing in it to come back to.
struct Begun<'a>(&'a Path);

impl Drop for Begun<'_> {
    fn drop(&mut self) {
        let rows = match std::fs::read(self.0) {
            Ok(held) => record_rows(&held).rows,
            Err(gone) if gone.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return,
        };
        // Its first row, which says where it is held, and no other.
        if rows.iter().all(|row| row.get("chat").is_some()) {
            let _ = std::fs::remove_file(self.0);
            let _ = std::fs::remove_file(self.0.with_extension("lock"));
        }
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
    Ok(dir.join(format!("{chat}.jsonl")))
}

/// How a chat was kept that this program cannot read all of.
const NEWER: &str = "kept by a newer telmoni, which can reopen it";

/// A chat as `resume` lists it.
pub(super) struct Held {
    pub(super) id: String,
    pub(super) started: u64,
    turns: usize,
    /// The names of the agents that worked in it, in order.
    pub(super) agents: Vec<String>,
    /// The person's first message, in a line.
    first: String,
    last_agent: Option<String>,
    pub(super) cwd: Option<PathBuf>,
    /// Whether it is written as only a later version knows.
    newer: bool,
}

/// Every chat in `dir`, by its name, and what its file holds.
pub(super) fn each_chat(dir: &Path) -> impl Iterator<Item = (String, std::io::Result<Vec<u8>>)> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.filter_map(|entry| {
        let name = entry.file_name();
        let id = name.to_str()?.strip_suffix(".jsonl")?;
        Some((id.to_owned(), std::fs::read(entry.path())))
    })
}

/// The chats in `dir` held in `cwd`, newest first.
fn held_here(dir: &Path, cwd: &Path) -> Vec<Held> {
    let mut found: Vec<Held> = each_chat(dir)
        .filter_map(|(id, read)| Held::of(&id, &record_rows(&read.ok()?).rows))
        .filter(|held| held.cwd.as_deref() == Some(cwd))
        .collect();
    found.sort_by(Held::newest_first);
    found
}

impl Held {
    pub(super) fn newest_first(a: &Self, b: &Self) -> std::cmp::Ordering {
        b.started.cmp(&a.started).then(b.id.cmp(&a.id))
    }

    /// What the rows of its record say of chat `id`; none when it is no record.
    pub(super) fn of(id: &str, lines: &[serde_json::Value]) -> Option<Self> {
        let opening = lines.first()?;
        let field = |line: &serde_json::Value, key: &str| {
            line.get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let written_as = opening.get("chat").and_then(serde_json::Value::as_u64);
        let mut held = Self {
            id: id.to_owned(),
            started: opening.get("started")?.as_u64()?,
            turns: 0,
            agents: Vec::new(),
            first: String::new(),
            last_agent: None,
            cwd: field(opening, "cwd").map(PathBuf::from),
            newer: written_as.is_some_and(|number| number > WRITTEN_AS),
        };
        for line in lines {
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
            if from_person(line) {
                held.turns += 1;
                if held.first.is_empty() {
                    let text = field(line, "text").unwrap_or_default();
                    let text = printable(text.lines().next().unwrap_or_default());
                    held.first = cut_to(&text, 60, "…");
                }
            } else if let Some(by) = field(line, "by")
                && line.get("working").is_none()
            {
                held.last_agent = Some(by);
            }
        }
        Some(held)
    }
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
    wanted: Option<&String>,
    edge: Edge,
    record: PathBuf,
    reopened: bool,
    screen: bool,
) -> Result<()> {
    // ⚠ A line typed under a question nobody saw would answer it.
    if edge.at_terminal && !edge.seen {
        bail!(
            "a chat asks its questions on standard error, which you sent away from the terminal: \
             start it without that"
        );
    }
    let config = &edge.settings;
    let (cwd, binary) = (edge.cwd.as_path(), edge.binary.as_deref());
    if cwd.to_str().is_none() {
        bail!(
            "the name of this folder is not text, so no agent can be told of it: chat in another"
        );
    }
    let id = match wanted.or(config.agents.first()) {
        Some(id) if config.agents.contains(id) => id,
        Some(id) => bail!(
            "`{}` is not one of your agents: telmoni agent add {} adds it",
            printable(id),
            printable(id)
        ),
        None => bail!(
            "no agent to chat with: telmoni agent scan shows what is on this machine, \
             and telmoni agent add <ID> adds one"
        ),
    };
    let all = scan(&edge.roots, &config.agent_commands);
    let here = |added: &str| all.iter().find(|agent| agent.id == added);
    if here(id).is_none() {
        bail!(
            "`{}` is no longer found on this machine: telmoni agent scan shows what is",
            printable(id)
        );
    }
    // The person's other agents, asked here, where a chat with one would be.
    let rest: Vec<String> = config
        .agents
        .iter()
        .filter(|added| *added != id)
        .cloned()
        .collect();
    let others = |enough: &AtomicBool| {
        asked(config, &rest, &all, cwd, binary, enough)
            .into_iter()
            .map(|listed| match listed.agent {
                Some((agent, said)) => Other {
                    id: agent.id.clone(),
                    name: agent.name.clone(),
                    said: said.map_err(|why| format!("{why:#}")),
                },
                None => Other {
                    id: listed.id.to_owned(),
                    name: listed.id.to_owned(),
                    said: Err(GONE.to_owned()),
                },
            })
            .collect()
    };
    let start = |wanted: &str, slot: usize| -> Result<Process> {
        let Some(found) = here(wanted) else {
            bail!(GONE);
        };
        let sender = edge.sender.clone();
        let mut command = found.command();
        // ⚠ The person signs in to an agent themselves: it opens no browser
        // for that in the middle of a chat. One that is only asked what it
        // can do is not told so, or it leaves out how to sign in with one.
        command.env("NO_BROWSER", "1");
        Process::start(command, cwd, binary, move |message| {
            // The chat has ended when nothing receives.
            let _ = sender.send(Event::Agent(slot, message));
        })
    };
    // A chat reopened is locked already.
    let _lock = if reopened {
        None
    } else {
        let lock = lock_chat(&record)?;
        if record.exists() {
            bail!("a chat with that name already exists; start the chat again");
        }
        Some(lock)
    };
    let _begun = (!reopened).then_some(Begun(&record));
    // Before any other thread starts, so that each holds the signal back, and
    // a key pressed during the first turn never ends the program.
    interrupts(&edge.sender)?;
    let interactive = screen && terminal::supported();
    if !interactive {
        typed_lines(edge.sender.clone(), edge.at_terminal);
    }
    if reopened && let Some(chat) = record.file_stem().and_then(OsStr::to_str) {
        blank(&edge.shared, chat).with_context(|| {
            format!(
                "an agent could still read what you kept from it: the copies of this chat in {} \
                 could not be emptied",
                edge.shared.display()
            )
        })?;
    }
    let first = start(id, 0)?;
    let place = Place {
        thread: record
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or_default(),
        cwd,
        first: id,
        offered: &|id| config.offered(id),
        agents: config
            .agents
            .iter()
            .filter_map(|added| here(added))
            .map(|agent| (agent.id.clone(), agent.name.clone()))
            .collect(),
        called: by_program(),
        others: &others,
        start: &start,
        reviews: Some(&config.review_modes),
        files: Some((
            record.with_extension(SNAPSHOTS),
            edge.git_environment.clone(),
        )),
        record: Some(record.clone()),
        folders: Some(edge.folders.clone()),
        shared: Some(edge.shared.clone()),
    };
    let wide = Cell::new(None);
    let held = if interactive {
        terminal::hold(
            first,
            &edge.events,
            &edge.sender,
            place,
            edge.colour,
            SETTLE,
        )
    } else {
        run(
            first,
            &edge.events,
            &mut std::io::stdout().lock(),
            &mut std::io::stderr(),
            edge.at_terminal.then_some(Terminal {
                names: None,
                settle: SETTLE,
                columns: &|| columns(&wide),
                colour: edge.colour,
                whole: std::io::stdout().is_terminal(),
            }),
            place,
        )
    };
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
        Err(err) if err.is::<Stopped>() || err.to_string().starts_with("the agent stopped") => {
            let stopped = err
                .downcast_ref::<Stopped>()
                .map_or(id.as_str(), |stopped| stopped.id.as_str());
            let Some(found) = here(stopped) else {
                return Err(err);
            };
            let line = command_line(found);
            // One that never opened a session left nothing to come back to.
            let kept = err.is::<Stopped>() && record.is_file();
            match record.file_stem().and_then(OsStr::to_str) {
                Some(chat) if kept => bail!(
                    "{err}. telmoni resume {chat} reopens the chat. To see why it stopped, run \
                     it yourself: {line}"
                ),
                _ => bail!("{err}: to see why, run it yourself: {line}"),
            }
        }
        held => held,
    }
}

/// Why an agent added is not started.
const GONE: &str = "it is no longer found on this machine";

/// What ends the name of the folder a chat's snapshots of the files are
/// kept in, beside its record.
const SNAPSHOTS: &str = "files";

/// The folder of the copies of chats that agents can read.
const SHARED: &str = "shared";

/// What a chat named that has no record is told.
const NOT_HELD: &str = "is no chat of yours: telmoni resume lists them";

/// How long a permission request is on the screen before a line may answer
/// it: less than a person takes to read one and press a key.
const SETTLE: Duration = Duration::from_millis(400);

/// How wide a terminal is taken to be that does not say.
const COLUMNS: usize = 80;

/// How long what it said stands: it can be resized.
const RESIZED: Duration = Duration::from_millis(200);

/// How many columns the terminal typed at has, as it was `last` found or as
/// it is now.
fn columns(last: &Cell<Option<(Instant, usize)>>) -> usize {
    if let Some((at, columns)) = last.get()
        && at.elapsed() < RESIZED
    {
        return columns;
    }
    let columns = terminal::size().map(|(columns, _)| columns);
    let columns = columns.filter(|&columns| columns > 0).unwrap_or(COLUMNS);
    last.set(Some((Instant::now(), columns)));
    columns
}

/// The longest line a terminal takes, its newline included, where that is
/// known: what is typed past it is dropped, with nothing to say so.
const LONGEST_TYPED: Option<usize> = if cfg!(target_os = "linux") {
    Some(4096)
} else if cfg!(target_os = "macos") {
    Some(1024)
} else {
    None
};

/// Sends each line of standard input to `typed`, and when it came where a
/// person types it, then that it ended, from a thread of its own.
fn typed_lines(typed: Sender<Event>, at_terminal: bool) {
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut line = Vec::new();
        let gone = loop {
            // Bytes, not text: a byte that is no UTF-8 must not end the chat.
            match stdin.read_until(b'\n', &mut line) {
                // Ctrl-D ends the input and leaves the terminal there.
                Ok(0) => break !stdin.is_terminal(),
                Ok(_) => {}
                Err(_) => break true,
            }
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches(['\n', '\r']).to_owned();
            let said = match at_terminal {
                true if LONGEST_TYPED.is_some_and(|longest| line.len() >= longest) => Event::Cut,
                true => Event::Typed(text, Instant::now()),
                false => Event::Line(text),
            };
            if typed.send(said).is_err() {
                return;
            }
            line.clear();
        };
        // ⚠ With the terminal goes whoever could press Ctrl-C: a turn is not
        // waited for.
        if at_terminal && gone {
            let _ = typed.send(Event::Interrupt);
            let _ = typed.send(Event::Interrupt);
        }
        let _ = typed.send(Event::InputClosed);
    });
}

/// What Git needs of the environment to honour the person's ignore rules
/// where it lists the files of a folder, and nothing else of it.
fn git_environment() -> Vec<(&'static str, std::ffi::OsString)> {
    let count = std::env::var("GIT_CONFIG_COUNT").unwrap_or_default();
    // Each setting given there is two variables of its own, named here once
    // for as long as the program runs.
    let given = (0..count.parse().unwrap_or(0_usize))
        .take_while(|n| std::env::var_os(format!("GIT_CONFIG_KEY_{n}")).is_some())
        .flat_map(|n| ["KEY", "VALUE"].map(|part| format!("GIT_CONFIG_{part}_{n}")))
        .map(|name| -> &'static str { name.leak() });
    [
        "HOME",
        "XDG_CONFIG_HOME",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
        "GIT_CONFIG_COUNT",
    ]
    .into_iter()
    .chain(given)
    .filter_map(|key| std::env::var_os(key).map(|value| (key, value)))
    .collect()
}

/// Sends each Ctrl-C to the chat as an interrupt, where it stops the turn
/// and then the chat, in place of ending the program where it stands. Told to
/// end, by Ctrl-\ too, or its terminal gone, the program ends as from there:
/// what was said in the turn is kept, and the terminal is given back. Each
/// agent is in a process group of its own, so the keys reach this alone.
#[cfg(unix)]
fn interrupts(chat: &Sender<Event>) -> Result<()> {
    use nix::sys::signal::{SigSet, Signal};
    let ends = [Signal::SIGHUP, Signal::SIGQUIT, Signal::SIGTERM].into_iter();
    let ends = ends.filter(|signal| !ignored(*signal));
    // The last two are for the screen, which is then drawn again.
    let others = [Signal::SIGINT, Signal::SIGWINCH, Signal::SIGCONT];
    let heard: SigSet = ends.chain(others).collect();
    // Held back here and in each thread started after, and so left for the
    // one that waits: also in what is started, whose keeper lets it through.
    heard.thread_block()?;
    let chat = chat.clone();
    std::thread::spawn(move || {
        loop {
            match heard.wait() {
                Ok(Signal::SIGINT) if chat.send(Event::Interrupt).is_ok() => {}
                Ok(Signal::SIGINT) | Err(_) => return,
                Ok(Signal::SIGWINCH) => terminal::resized(),
                Ok(Signal::SIGCONT) => terminal::continued(),
                Ok(_) => break,
            }
        }
        for event in [Event::Interrupt, Event::Interrupt, Event::InputClosed] {
            let _ = chat.send(event);
        }
        // ⚠ A chat can be held up by a reader that has stopped reading it:
        // it ends all the same, and its agents with it.
        std::thread::spawn(|| {
            std::thread::sleep(HELD_UP);
            end_now();
        });
        // Who presses Ctrl-\ once more does not wait for that.
        while let Ok(signal) = heard.wait() {
            if signal == Signal::SIGQUIT {
                end_now();
            }
        }
    });
    Ok(())
}

/// Ends the program where it stands, its terminal given back.
#[cfg(unix)]
fn end_now() -> ! {
    terminal::give_back();
    std::process::exit(1)
}

/// How long a chat is given to end once the program is told to: time to stop
/// its agents and to take a last snapshot.
#[cfg(unix)]
const HELD_UP: Duration = Duration::from_secs(30);

/// Whether this program was started to ignore `signal`, as `nohup` has it do.
/// ⚠ Linux keeps one that is held back for whoever waits, ignored or not;
/// where there is no `/proc` to say so, the system drops it.
#[cfg(unix)]
fn ignored(signal: nix::sys::signal::Signal) -> bool {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let mask = status.lines().find_map(|line| line.strip_prefix("SigIgn:"));
    let mask = mask.and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok());
    mask.is_some_and(|mask| mask >> (signal as i32 - 1) & 1 == 1)
}

/// Whether what a chat asks goes with the rest of it through one pipe, as
/// below `2>&1 | tee`: it is then read where that is.
#[cfg(unix)]
fn one_pipe() -> bool {
    use std::os::fd::{AsFd, BorrowedFd};
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let pipe = |end: BorrowedFd<'_>| {
        let end = std::fs::File::from(end.try_clone_to_owned().ok()?);
        let held = end.metadata().ok()?;
        held.file_type().is_fifo().then(|| (held.dev(), held.ino()))
    };
    let answers = pipe(std::io::stdout().as_fd());
    answers.is_some() && answers == pipe(std::io::stderr().as_fd())
}

#[cfg(not(unix))]
fn one_pipe() -> bool {
    false
}

/// Elsewhere Ctrl-C ends the program, and its watcher ends the agent.
#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "it can fail on Unix")]
fn interrupts(_chat: &Sender<Event>) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new chat's record is deleted, with its lock, where no row but the
    /// first has ended in it: one cut short is no row.
    #[test]
    fn a_record_that_holds_its_first_row_alone_is_deleted() {
        let name = format!("telmoni-begun-{}", uuid::Uuid::now_v7());
        let scratch = std::env::temp_dir().join(name);
        std::fs::create_dir(&scratch).unwrap();
        let (record, lock) = (scratch.join("one.jsonl"), scratch.join("one.lock"));
        let first = "{\"chat\":1,\"cwd\":\"/\",\"started\":1}\n";
        let said = "{\"by\":\"developer\",\"to\":\"fake\",\"text\":\"hi\"}";
        for (more, kept) in [
            (String::new(), false),
            (format!("{said}\n"), true),
            (format!("{{\"agent\":\"fake\"}}\n{said}"), true),
            (said.to_owned(), false),
            ("{\"by\":\"devel".to_owned(), false),
        ] {
            std::fs::write(&record, format!("{first}{more}")).unwrap();
            std::fs::write(&lock, "").unwrap();
            drop(Begun(&record));
            assert_eq!((record.exists(), lock.exists()), (kept, kept), "{more:?}");
        }
        // One that was never written leaves no lock either.
        std::fs::write(&lock, "").unwrap();
        drop(Begun(&record));
        assert!(!record.exists() && !lock.exists());
        std::fs::remove_dir_all(scratch).unwrap();
    }

    /// The list counts a message once its row has ended: one cut short is
    /// none, whole as it looks, and a record with no row that ended is none.
    #[test]
    fn the_list_reads_no_row_that_was_cut_short() {
        let first = "{\"chat\":1,\"cwd\":\"/work\",\"started\":7}\n";
        let said = "{\"by\":\"developer\",\"to\":\"fake\",\"text\":\"hi\"}";
        let turns = |record: String| {
            Held::of("1", &record_rows(record.as_bytes()).rows).map(|held| held.turns)
        };
        assert_eq!(turns(format!("{first}{said}\n")), Some(1));
        assert_eq!(turns(format!("{first}{said}")), Some(0));
        assert_eq!(turns(format!("{first}{said}\n{said}")), Some(1));
        assert_eq!(turns(first.trim_end().to_owned()), None);
    }

    /// A chat's lock is beside its record, in a folder made for its owner
    /// alone, as the lock is.
    #[cfg(unix)]
    #[test]
    fn a_chats_lock_and_its_folder_are_their_owners_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let name = format!("telmoni-lock-{}", uuid::Uuid::now_v7());
        let scratch = std::env::temp_dir().join(name);
        let record = scratch.join("chats").join("one.jsonl");
        let lock = lock_chat(&record).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            (mode(&scratch), mode(&scratch.join("chats"))),
            (0o700, 0o700)
        );
        assert_eq!(mode(&record.with_extension("lock")), 0o600);
        drop(lock);
        std::fs::remove_dir_all(scratch).unwrap();
    }
}
