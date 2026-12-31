//! An agent is started by a process of this program's own that stays beside
//! it, its keeper. When this program says so, or has died however it died,
//! the keeper ends the agent and everything the agent started: also where it
//! is asked to end itself. Where the keeper is killed, this program ends the
//! agent.
//!
//! ⚠ A process that has left the agent's group is found on Linux alone:
//! elsewhere what is ended is the group.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

/// How long what is told to end is given before it is made to.
pub(crate) const GRACE: Duration = Duration::from_secs(3);

/// The hidden command `main` gives a keeper.
pub const KEEP_COMMAND: &str = "__keep";

/// What ends an agent and all it started, once it is let go.
#[derive(Debug)]
pub(crate) enum Hold {
    /// The line to its keeper, which ends them when the line closes, and the
    /// process group of the agent it keeps.
    #[cfg(unix)]
    Keeper(
        #[expect(dead_code, reason = "it is held to be closed")] std::os::unix::net::UnixStream,
        u32,
    ),
    /// Its process group, where there is no keeper.
    Group(u32),
}

impl Hold {
    /// Ends them: a keeper's process is left to say when it has.
    pub(crate) fn let_go(self) {
        match self {
            #[cfg(unix)]
            Self::Keeper(..) => {}
            Self::Group(group) => end_group(group),
        }
    }

    /// The agent, where a keeper stays beside it: its process and its group.
    pub(crate) fn kept(&self) -> Option<u32> {
        match self {
            #[cfg(unix)]
            Self::Keeper(_, agent) => Some(*agent),
            Self::Group(_) => None,
        }
    }

    /// What is left to do once the process started has `ended`: a keeper
    /// that was killed has ended nothing.
    pub(crate) fn after(&self) -> impl FnOnce(io::Result<ExitStatus>) + Send + use<> {
        let group = self.kept();
        move |ended| {
            if let Some(group) = group
                && ended.is_ok_and(|status| status.code().is_none())
            {
                end_group(group);
            }
        }
    }
}

/// Starts `agent`, its input and output piped and its errors dropped, under
/// a keeper run from `binary`: by itself where no keeper can be run.
pub(crate) fn start(mut agent: Command, binary: Option<&Path>) -> io::Result<(Child, Hold)> {
    #[cfg(unix)]
    if let Some(binary) = binary
        && let Some(kept) = kept(&agent, binary)?
    {
        return Ok(kept);
    }
    #[cfg(not(unix))]
    let _ = binary;
    agent
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    own_group(&mut agent);
    #[cfg(unix)]
    let child = unix::let_through(|| spawned(&mut agent))?;
    #[cfg(not(unix))]
    let child = spawned(&mut agent)?;
    let group = child.id();
    Ok((child, Hold::Group(group)))
}

/// Starts `command`, trying again while its file is still open for
/// writing, as one just installed or updated can be for a moment.
fn spawned(command: &mut Command) -> io::Result<Child> {
    let mut tries = 0;
    loop {
        match command.spawn() {
            Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            started => return started,
        }
    }
}

/// Whether the process `id` still runs, one of this person's own.
pub(crate) fn runs(id: u32) -> bool {
    #[cfg(unix)]
    return unix::runs(id);
    #[cfg(not(unix))]
    {
        let _ = id;
        false
    }
}

/// A process that still runs below another, and what it was started as.
#[derive(Debug)]
pub(crate) struct Below {
    pub(crate) id: u32,
    pub(crate) parent: u32,
    pub(crate) args: Vec<String>,
}

impl Below {
    /// The folder it works in, where that can be told.
    pub(crate) fn folder(&self) -> Option<PathBuf> {
        std::fs::read_link(format!("/proc/{}/cwd", self.id)).ok()
    }
}

/// All that runs below the process `id`, each behind its parent. ⚠ Nothing is
/// known of it but on Linux.
pub(crate) fn below(id: u32) -> Vec<Below> {
    #[cfg(target_os = "linux")]
    return unix::below(id);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = id;
        Vec::new()
    }
}

/// Has what `command` starts lead a process group of its own.
#[cfg(unix)]
pub(crate) fn own_group(command: &mut Command) {
    std::os::unix::process::CommandExt::process_group(command, 0);
}

#[cfg(not(unix))]
pub(crate) fn own_group(_command: &mut Command) {}

#[cfg(unix)]
use unix::{end_group, kept};

#[cfg(unix)]
pub use unix::keep;

#[cfg(not(unix))]
fn end_group(_group: u32) {}

#[cfg(not(unix))]
pub fn keep(_binary: Option<&Path>, _agent: &[OsString], _started: Option<u32>) {}

#[cfg(unix)]
mod unix {
    use std::collections::HashSet;
    use std::io::{Read, Write};
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::CommandExt as _;
    use std::sync::mpsc::channel;
    use std::time::Instant;

    use nix::errno::Errno;
    use nix::sys::signal::{SigSet, SigmaskHow, Signal, kill};
    use nix::sys::wait::wait;
    use nix::unistd::{Pid, setsid};

    use super::*;

    /// What a keeper's word that the agent has started, or why not, opens
    /// with: what else a program could write there is no keeper's.
    const KEPT: [u8; 4] = *b"kept";

    /// How long a keeper has to start the agent.
    const START: Duration = Duration::from_secs(20);

    /// How often what was told to end is looked at.
    const LOOK: Duration = Duration::from_millis(20);

    /// Has `start` start a process with no signal held back in it: a chat
    /// holds some back to hear them, and what is started has that from it.
    pub(super) fn let_through<T>(start: impl FnOnce() -> T) -> T {
        let held = SigSet::empty().thread_swap_mask(SigmaskHow::SIG_SETMASK);
        let started = start();
        if let Ok(held) = held {
            let _ = held.thread_set_mask();
        }
        started
    }

    /// Starts `agent` under a keeper; none when no keeper runs from `binary`.
    pub(super) fn kept(agent: &Command, binary: &Path) -> io::Result<Option<(Child, Hold)>> {
        let Ok((line, theirs)) = UnixStream::pair() else {
            return Ok(None);
        };
        let mut keeper = Command::new(binary);
        keeper
            .args([KEEP_COMMAND, "--"])
            .arg(agent.get_program())
            .args(agent.get_args())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Three of its files can be named here, and the agent needs two.
            .stderr(Stdio::from(OwnedFd::from(theirs)));
        if let Some(folder) = agent.get_current_dir() {
            keeper.current_dir(folder);
        }
        for (key, value) in agent.get_envs() {
            match value {
                Some(value) => keeper.env(key, value),
                None => keeper.env_remove(key),
            };
        }
        let Ok(mut child) = keeper.spawn() else {
            return Ok(None);
        };
        // It holds the keeper's end of the line, which would never close.
        drop(keeper);
        let mut said = [[0; 4]; 3];
        let heard = line
            .set_read_timeout(Some(START))
            .and_then(|()| (&line).read_exact(said.as_flattened_mut()));
        let [kept, why, group] = said;
        if heard.is_err() || kept != KEPT {
            // A keeper that took too long still ends what it started, once its
            // line closes.
            drop(line);
            std::thread::spawn(move || child.wait());
            return Ok(None);
        }
        match i32::from_le_bytes(why) {
            0 => {
                let group = u32::from_le_bytes(group);
                Ok(Some((child, Hold::Keeper(line, group))))
            }
            why => {
                let _ = child.wait();
                Err(io::Error::from_raw_os_error(why))
            }
        }
    }

    /// Runs as a keeper from `binary`: starts `agent`, a program and its
    /// arguments, on this process's own input and output, and says how that
    /// went on the line it was given as its error output. Then it gives up
    /// all but that line by becoming itself again, for the agent it has
    /// `started`, and stays until that ends or the line closes.
    pub fn keep(binary: Option<&Path>, agent: &[OsString], started: Option<u32>) {
        let Ok(line) = std::io::stderr().as_fd().try_clone_to_owned() else {
            return;
        };
        let mut line = UnixStream::from(line);
        if let Some(started) = started {
            stay(line, started);
            return;
        }
        // Out of the terminal's reach: its Ctrl-C and its closing are for the
        // chat, and nothing an agent runs can write to it or read from it.
        let _ = setsid();
        // What loses its parent among all the agent starts is then given to
        // this process, wherever it has moved to.
        #[cfg(target_os = "linux")]
        let _ = nix::sys::prctl::set_child_subreaper(true);
        let Some((program, args)) = agent.split_first() else {
            return;
        };
        // ⚠ A chat holds Ctrl-C back to hear it, and what is held back is so
        // in all that is started from it. The agent has its signals.
        let _ = SigSet::empty().thread_set_mask();
        let mut start = Command::new(program);
        start.args(args).stderr(Stdio::null());
        own_group(&mut start);
        let started = spawned(&mut start);
        let _ = to_end().thread_block();
        let (why, id) = match &started {
            Ok(agent) => (0, agent.id()),
            Err(why) => (why.raw_os_error().unwrap_or(Errno::EINVAL as i32), 0),
        };
        let said = [KEPT, why.to_le_bytes(), id.to_le_bytes()];
        // The program at the other end may be gone already: the line says so.
        let _ = line.write_all(said.as_flattened());
        let Ok(started) = started else {
            return;
        };
        // ⚠ The agent's pipes are the agent's alone: each must close as it
        // does. The same process goes on, so the agent is still its child.
        if let (Some(binary), Ok(line)) = (binary, line.try_clone()) {
            let _ = Command::new(binary)
                .args([KEEP_COMMAND, "--started", &started.id().to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::from(OwnedFd::from(line)))
                .exec();
        }
        stay(line, started.id());
    }

    /// The signals by which a process is asked to end: a keeper holds them
    /// back, to end the agent first.
    fn to_end() -> SigSet {
        [
            Signal::SIGHUP,
            Signal::SIGINT,
            Signal::SIGQUIT,
            Signal::SIGTERM,
        ]
        .into_iter()
        .collect()
    }

    /// Waits for the agent `started` to end, for `line` to close or to be
    /// asked to end, and ends whatever is left of all it started.
    fn stay(mut line: UnixStream, started: u32) {
        let agent = pid(started);
        let (closed, over) = channel::<()>();
        let (ended, asked) = (closed.clone(), closed.clone());
        std::thread::spawn(move || {
            if to_end().wait().is_ok() {
                let _ = asked.send(());
            }
        });
        std::thread::spawn(move || {
            // Nothing is ever written here, so a read returns as it closes.
            let _ = line.read(&mut [0; 1]);
            let _ = closed.send(());
        });
        std::thread::spawn(move || {
            // Each process given to this one is buried as it ends.
            loop {
                match wait() {
                    Ok(status) if status.pid() == agent => {
                        let _ = ended.send(());
                    }
                    Ok(_) | Err(Errno::EINTR) => {}
                    Err(_) => return,
                }
            }
        });
        let _ = over.recv();
        if let Some(agent) = agent {
            end(|| left(agent));
        }
    }

    /// A process's id as a signal is sent to it. ⚠ None for one that would
    /// name every process, or this one's own group.
    fn pid(id: u32) -> Option<Pid> {
        i32::try_from(id)
            .ok()
            .filter(|&id| id > 1)
            .map(Pid::from_raw)
    }

    /// Whether `id` is of a process that this one may end.
    pub(super) fn runs(id: u32) -> bool {
        pid(id).is_some_and(|id| kill(id, None).is_ok())
    }

    /// Ends what is left of `group`.
    pub(super) fn end_group(group: u32) {
        if let Some(group) = pid(group) {
            end(|| of_group(group));
        }
    }

    /// Ends all that `left` finds until it finds nothing twice over: each is
    /// asked to once, and after the grace made to. What will not end even
    /// then is another person's, and is left.
    fn end(left: impl Fn() -> Vec<Pid>) {
        let began = Instant::now();
        let mut asked = HashSet::new();
        let mut empty = false;
        while began.elapsed() < GRACE * 2 {
            let found = left();
            if found.is_empty() && std::mem::replace(&mut empty, true) {
                return;
            }
            empty = found.is_empty();
            for one in found {
                // ⚠ Sent as soon as it is found: an id can come to name another.
                if began.elapsed() >= GRACE {
                    let _ = kill(one, Signal::SIGKILL);
                } else if asked.insert(one) {
                    let _ = kill(one, Signal::SIGTERM);
                }
            }
            std::thread::sleep(LOOK);
        }
    }

    /// `group` as the one thing to send a signal to, while it has a process.
    fn of_group(group: Pid) -> Vec<Pid> {
        let whole = Pid::from_raw(-group.as_raw());
        match kill(whole, None) {
            Ok(()) => vec![whole],
            Err(_) => Vec::new(),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn left(agent: Pid) -> Vec<Pid> {
        of_group(agent)
    }

    /// Every process still running that this one, or one it started,
    /// started: the agent's group alone where `/proc` cannot be read.
    #[cfg(target_os = "linux")]
    fn left(agent: Pid) -> Vec<Pid> {
        let Some(all) = running() else {
            return of_group(agent);
        };
        let found = under(&all, nix::unistd::getpid().as_raw());
        found.into_iter().map(|(id, _)| Pid::from_raw(id)).collect()
    }

    /// Every process still running, and its parent.
    #[cfg(target_os = "linux")]
    fn running() -> Option<Vec<(i32, i32)>> {
        let listed = std::fs::read_dir("/proc").ok()?.flatten();
        let all = listed.filter_map(|entry| {
            let id = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read(entry.path().join("stat")).ok()?;
            let (parent, running) = parent(&String::from_utf8_lossy(&stat))?;
            running.then_some((id, parent))
        });
        Some(all.collect())
    }

    /// Those of `all` that `top`, or one it started, started, each behind its
    /// parent.
    #[cfg(target_os = "linux")]
    fn under(all: &[(i32, i32)], top: i32) -> Vec<(i32, i32)> {
        let mut found = Vec::new();
        let mut at = Some(top);
        for next in 0.. {
            let Some(one) = at else {
                break;
            };
            found.extend(all.iter().filter(|(_, of)| *of == one));
            at = found.get(next).map(|(id, _)| *id);
        }
        found
    }

    /// All that runs below the process `id`, as [`super::below`] has it.
    #[cfg(target_os = "linux")]
    pub(super) fn below(id: u32) -> Vec<Below> {
        let all = running().unwrap_or_default();
        let found = i32::try_from(id).map_or_else(|_| Vec::new(), |id| under(&all, id));
        let one = |(id, parent): (i32, i32)| {
            let args = std::fs::read(format!("/proc/{id}/cmdline")).ok()?;
            let args = args.split(|&byte| byte == 0).filter(|arg| !arg.is_empty());
            Some(Below {
                id: id.unsigned_abs(),
                parent: parent.unsigned_abs(),
                args: args
                    .map(|arg| String::from_utf8_lossy(arg).into_owned())
                    .collect(),
            })
        };
        found.into_iter().filter_map(one).collect()
    }

    /// The parent a process's `stat` names, and whether it is still running.
    /// ⚠ Its name comes before, in brackets, and can hold anything. One whose
    /// first thread has ended reads as over while the others go on.
    #[cfg(target_os = "linux")]
    fn parent(stat: &str) -> Option<(i32, bool)> {
        let fields = stat.rsplit_once(')')?.1.split_whitespace();
        let fields: Vec<&str> = fields.collect();
        let over = matches!(*fields.first()?, "Z" | "X" | "x");
        let threads = fields.get(17).and_then(|many| many.parse::<u32>().ok());
        let running = !over || threads.is_some_and(|many| many > 1);
        Some((fields.get(1)?.parse().ok()?, running))
    }

    #[cfg(all(test, target_os = "linux"))]
    mod tests {
        use super::*;

        /// A process's name can hold what the fields after it look like.
        #[test]
        fn a_process_is_read_past_its_name() {
            assert_eq!(parent("7 (sh) S 3 7 7"), Some((3, true)));
            assert_eq!(parent("7 (a) S 1 (b)) Z 4 7"), Some((4, false)));
            assert_eq!(parent("7 (sh"), None);
            // One whose first thread is over goes on with its others.
            let threads = |many| {
                parent(&format!(
                    "7 (a) Z 3 7 7 0 -1 4 0 0 0 0 1 1 0 0 20 0 {many} 0"
                ))
            };
            assert_eq!(threads(1), Some((3, false)));
            assert_eq!(threads(2), Some((3, true)));
        }

        /// No id a signal would carry further than the process it names.
        #[test]
        fn a_signal_names_one_process() {
            for id in [0, 1, u32::MAX] {
                assert_eq!(pid(id), None, "{id}");
            }
            assert_eq!(pid(7), Some(Pid::from_raw(7)));
        }
    }
}
