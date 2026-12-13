//! An agent's process group: started apart, watched, and ended whole.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tracing::debug;

use crate::acp::GRACE;

/// How long an agent that has exited is given for its last lines to be read.
pub(in crate::acp) const LAST_WORDS: Duration = Duration::from_millis(500);

/// Starts `command`, trying again while its file is still open for
/// writing, as one just installed or updated can be for a moment.
pub(in crate::acp) fn spawned(command: &mut Command) -> std::io::Result<Child> {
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
pub(in crate::acp) const DONE: &[u8] = b"q";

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
    if !signal_group(group, GroupSignal::Probe) {
        return;
    }
    signal_group(group, GroupSignal::Terminate);
    let deadline = Instant::now() + GRACE;
    while signal_group(group, GroupSignal::Probe) {
        if Instant::now() >= deadline {
            signal_group(group, GroupSignal::Kill);
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The hidden command `main` gives the watching process.
pub const WATCH_COMMAND: &str = "__watch";

pub(in crate::acp) fn watcher(binary: &Path, group: u32) -> Option<Child> {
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

pub(in crate::acp) enum GroupSignal {
    Probe,
    Terminate,
    Kill,
}

/// A direct group signal avoids platform differences in how kill parses negative PIDs.
#[cfg(unix)]
pub(in crate::acp) fn signal_group(group: u32, signal: GroupSignal) -> bool {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;

    let Ok(pid) = i32::try_from(group) else {
        return false;
    };
    let signal = match signal {
        GroupSignal::Probe => None,
        GroupSignal::Terminate => Some(Signal::SIGTERM),
        GroupSignal::Kill => Some(Signal::SIGKILL),
    };
    pid > 1 && killpg(Pid::from_raw(pid), signal).is_ok()
}

#[cfg(not(unix))]
pub(in crate::acp) fn signal_group(_group: u32, _signal: GroupSignal) -> bool {
    false
}
