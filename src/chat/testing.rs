//! A project's tests, run in a checkout of their own made from a snapshot
//! of the files: as they were when an evaluation began, or as a run's turn
//! left them. ⚠ The command is the project's, but the code it runs may be
//! an agent's, and it runs as the person's own tests do, in that checkout,
//! which goes with it.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use super::Event;
use super::runs::{self, Origin, View};
use crate::output::{printable, printable_error, spent};

/// How long a project's tests are given in a checkout.
pub(super) const LIMIT: Duration = Duration::from_secs(10 * 60);

/// How tests, a review or a run stand that were told to stop.
pub(super) const STOPPED: &str = "stopped";
/// How a review or a run stands while it is being stopped.
pub(super) const STOPPING: &str = "stopping";

/// The most of what tests print that is read back, from its end, and the
/// most lines of that kept.
const KEPT: usize = 16 * 1024;
const LINES: usize = 10;

/// How often tests at work are looked at, to end them when they are told
/// to or their time is up.
const LOOKED: Duration = Duration::from_millis(50);

/// What tests are started with.
#[derive(Debug, Clone)]
pub struct Start {
    /// Their number among the chat's tests, which their end is sent with.
    pub job: usize,
    /// The command, as the project's settings name it.
    pub command: String,
    /// The snapshot laid out in their checkout.
    pub snapshot: String,
    /// Their own folder, which their checkout is made in and goes with them.
    pub home: PathBuf,
    /// The chat's store of snapshots; the developer's repository, the
    /// chat's folder in it and the commit it is at; and the ignore rules
    /// a checkout is listed by: as a run's checkout is made.
    pub store: PathBuf,
    pub top: PathBuf,
    pub within: PathBuf,
    pub head: Option<String>,
    pub rules: Vec<u8>,
    /// How long they are given.
    pub limit: Duration,
}

/// How a project's tests ended in one checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tests {
    /// Whether they passed; none where they did not finish.
    pub passed: Option<bool>,
    /// How they ended, as a line says it.
    pub ended: String,
    /// The last lines they printed.
    pub last: Vec<String>,
    /// How long they took.
    pub took: Duration,
}

pub(crate) fn tests_apart(
    command: &str,
    tree: &Path,
    within: &Path,
) -> Result<(Command, Box<dyn Send>)> {
    let mut start = Command::new("/bin/sh");
    start
        .args(["-c", command])
        .current_dir(crate::checkout::folder(tree, within)?);
    Ok((start, Box::new(())))
}

/// Tests at work: stopped or dropped, they are ended, and their folder goes.
pub struct Worker {
    job: usize,
    snapshot: String,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Makes the tests' checkout and runs them there; their end is sent as
    /// an event, with their number. `made` makes the command that runs
    /// them, given the command, the checkout and its folder that is the
    /// chat's, and what must be kept while it runs; `view` says how Git
    /// reads the checkout.
    pub fn start(
        start: Start,
        events: Sender<Event>,
        made: impl FnOnce(&str, &Path, &Path) -> Result<(Command, Box<dyn Send>)> + Send + 'static,
        view: impl FnOnce(&Path, &Path, &Path) -> Result<View> + Send + 'static,
    ) -> Self {
        let (job, snapshot) = (start.job, start.snapshot.clone());
        let cancelled = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&cancelled);
        let thread = std::thread::spawn(move || {
            let ended = tests_in(&start, made, view, &stopped);
            // ⚠ Nothing of theirs is running by now: what they left goes
            // with their folder, or with the chat's runs when it is forgotten.
            let _ = crate::storage::delete_tree(&start.home);
            let ended = match ended {
                Ok(Some(tests)) => Ok(tests),
                Ok(None) => Err(STOPPED.to_owned()),
                Err(why) => Err(printable_error(&why)),
            };
            let _ = events.send(Event::Tested(start.job, ended));
        });
        Self {
            job,
            snapshot,
            cancelled,
            thread: Some(thread),
        }
    }

    /// Their number among the chat's tests.
    pub(super) fn job(&self) -> usize {
        self.job
    }

    /// The snapshot they test.
    pub(super) fn snapshot(&self) -> &str {
        &self.snapshot
    }

    /// Tells them to stop: their end follows as an event, as any end does.
    pub(super) fn stop(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Makes the checkout `start` names, lays its snapshot out there and runs
/// the tests in it: how they ended, or none when they were stopped first.
fn tests_in(
    start: &Start,
    made: impl FnOnce(&str, &Path, &Path) -> Result<(Command, Box<dyn Send>)>,
    view: impl FnOnce(&Path, &Path, &Path) -> Result<View>,
    stopped: &AtomicBool,
) -> Result<Option<Tests>> {
    // What a chat ended in the middle of tests left is theirs, and goes.
    crate::storage::delete_tree(&start.home).context("deleting what earlier tests left")?;
    let origin = Origin {
        top: &start.top,
        head: start.head.as_deref(),
        rules: &start.rules,
        branch: "telmoni/tests",
    };
    let chat = (start.store.as_path(), start.within.as_path());
    let (tree, _) = runs::laid_out(&origin, &start.home, chat, &start.snapshot, view)?;
    if stopped.load(Ordering::Acquire) {
        return Ok(None);
    }
    let made = made(&start.command, &tree, &start.within)?;
    tested(made, start.limit, stopped)
}

/// Runs what `made` starts, kept by what comes with it, until it ends,
/// `limit` has passed or `stopped` is set: how it ended, or none when it
/// was stopped. ⚠ It is started in a process group of its own, ended once
/// it has: nothing it started outlives it.
fn tested(
    (mut start, kept): (Command, Box<dyn Send>),
    limit: Duration,
    stopped: &AtomicBool,
) -> Result<Option<Tests>> {
    let (reading, writing) = std::io::pipe()?;
    start
        .stdin(Stdio::null())
        .stdout(writing.try_clone()?)
        .stderr(writing);
    crate::acp::own_group(&mut start);
    let began = Instant::now();
    let mut child = start.spawn().context("the tests could not be started")?;
    // Their output ends once nothing holds it open, this process included.
    drop(start);
    let group = child.id();
    let (printed, read) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = printed.send(last_lines(reading));
    });
    // Reaped as it exits: a group its exited first process is still in
    // would never be seen to empty.
    let (exited, waited) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = exited.send(child.wait());
    });
    let status = loop {
        match waited.recv_timeout(LOOKED) {
            Ok(status) => break Some(status),
            Err(RecvTimeoutError::Timeout)
                if stopped.load(Ordering::Acquire) || began.elapsed() >= limit =>
            {
                crate::acp::end_group(group);
                let _ = waited.recv();
                if stopped.load(Ordering::Acquire) {
                    return Ok(None);
                }
                break None;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                break Some(Err(std::io::Error::other("the waiting stopped")));
            }
        }
    };
    let took = began.elapsed();
    // What they started may have outlived them, in their group.
    crate::acp::end_group(group);
    let status = status
        .transpose()
        .context("the tests could not be waited for")?;
    drop(kept);
    // Something they left behind may hold their output open: not waited on.
    let last = read
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_default();
    let (passed, ended) = match status {
        Some(status) if status.success() => (Some(true), "passed".to_owned()),
        Some(status) => (
            Some(false),
            match status.code() {
                Some(code) => format!("failed (exit {code})"),
                None => "failed (ended by a signal)".to_owned(),
            },
        ),
        None => (None, format!("did not finish within {}", spent(limit))),
    };
    Ok(Some(Tests {
        passed,
        ended,
        last,
        took,
    }))
}

/// The last lines `reading` gives before it ends, each made printable.
fn last_lines(mut reading: impl Read) -> Vec<String> {
    let mut kept: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reading.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => kept.extend_from_slice(chunk.get(..read).unwrap_or_default()),
            Err(why) if why.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
        if kept.len() > 2 * KEPT {
            kept.drain(..kept.len() - KEPT);
        }
    }
    let text = String::from_utf8_lossy(&kept);
    let lines: Vec<String> = text
        .lines()
        .map(printable)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let from = lines.len().saturating_sub(LINES);
    lines.into_iter().skip(from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shell running `script`, kept by nothing.
    fn shell(script: &str) -> (Command, Box<dyn Send>) {
        let mut start = Command::new("/bin/sh");
        start.args(["-c", script]);
        (start, Box::new(()))
    }

    /// A folder of the test's own.
    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("telmoni-tested-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Whether the process `pid` the file at `path` names is there still.
    fn alive(path: &Path) -> bool {
        let pid = std::fs::read_to_string(path).unwrap();
        Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn how_tests_end_is_said_with_their_last_lines() {
        let never = AtomicBool::new(false);
        let passed = tested(shell("echo one; echo two >&2"), LIMIT, &never)
            .unwrap()
            .unwrap();
        assert_eq!(passed.passed, Some(true));
        assert_eq!(passed.ended, "passed");
        assert_eq!(passed.last, ["one", "two"]);
        let failed = tested(shell("seq 1 30; exit 3"), LIMIT, &never)
            .unwrap()
            .unwrap();
        assert_eq!(failed.passed, Some(false));
        assert_eq!(failed.ended, "failed (exit 3)");
        let last: Vec<String> = (21..=30).map(|n| n.to_string()).collect();
        assert_eq!(failed.last, last);
        let killed = tested(shell("kill -9 $$"), LIMIT, &never).unwrap().unwrap();
        assert_eq!(killed.passed, Some(false));
        assert_eq!(killed.ended, "failed (ended by a signal)");
    }

    #[test]
    fn what_tests_leave_running_is_ended_with_them() {
        let never = AtomicBool::new(false);
        let dir = folder("left");
        let pid = dir.join("pid");
        let script = format!("sleep 30 & echo $! > {}", pid.display());
        let ended = tested(shell(&script), LIMIT, &never).unwrap().unwrap();
        assert_eq!(ended.ended, "passed");
        assert!(!alive(&pid));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tests_past_their_time_or_told_to_stop_are_ended() {
        let never = AtomicBool::new(false);
        let late = tested(shell("exec sleep 30"), Duration::ZERO, &never)
            .unwrap()
            .unwrap();
        assert_eq!(late.passed, None);
        assert_eq!(late.ended, "did not finish within 0s");
        let dir = folder("stopped");
        let pid = dir.join("pid");
        let stopped = AtomicBool::new(false);
        let script = format!("sleep 30 & echo $! > {}; exec sleep 30", pid.display());
        let ended = std::thread::scope(|scope| {
            // Stopped once all it starts has started.
            scope.spawn(|| {
                while !std::fs::read_to_string(&pid).is_ok_and(|read| read.ends_with('\n')) {
                    std::thread::yield_now();
                }
                stopped.store(true, Ordering::Release);
            });
            tested(shell(&script), LIMIT, &stopped).unwrap()
        });
        assert_eq!(ended, None);
        assert!(!alive(&pid));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
