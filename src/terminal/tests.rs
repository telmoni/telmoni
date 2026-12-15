//! The terminal on the tests' own pseudo-terminals, driven in a helper
//! process so its signals stay apart, and awaited under deadlines, no sleeps.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{Signal, kill};
use nix::sys::termios::{Termios, tcgetattr};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::Pid;

use super::events::{Event, Signals};
use super::guard::Modes;
use super::input::{Held, Input, Key, Received};
use super::*;

/// How long a test waits for what it expects.
const WAIT: Duration = Duration::from_secs(8);

/// A pseudo-terminal, 80 columns by 24 rows: `slave` is the terminal, and
/// `master` what a terminal emulator would hold.
pub(crate) struct Pty {
    pub(crate) master: File,
    pub(crate) slave: File,
}

impl Pty {
    pub(crate) fn open() -> Self {
        #[cfg(target_os = "linux")]
        let (master, slave) = {
            use nix::fcntl::OFlag;
            use nix::pty::{grantpt, posix_openpt, ptsname_r, unlockpt};
            use std::os::unix::fs::OpenOptionsExt;

            // A concurrent helper must never inherit a master, even between open and dup.
            let master = posix_openpt(OFlag::O_RDWR | OFlag::O_NOCTTY | OFlag::O_CLOEXEC).unwrap();
            grantpt(&master).unwrap();
            unlockpt(&master).unwrap();
            let slave = File::options()
                .read(true)
                .write(true)
                .custom_flags(OFlag::O_NOCTTY.bits())
                .open(ptsname_r(&master).unwrap())
                .unwrap();
            (File::from(OwnedFd::from(master)), slave)
        };
        #[cfg(not(target_os = "linux"))]
        let (master, slave) = {
            let pty = nix::pty::openpty(None, None).unwrap();
            (
                File::from(pty.master).try_clone().unwrap(),
                File::from(pty.slave).try_clone().unwrap(),
            )
        };
        rustix::io::ioctl_fionbio(&master, true).unwrap();
        let pty = Self { master, slave };
        pty.resize(80, 24);
        pty
    }

    /// Poll the only master so closing it also disconnects the helper.
    pub(crate) fn read_by(&mut self, deadline: Instant) -> io::Result<Vec<u8>> {
        let mut bytes = [0; 4096];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let timeout = PollTimeout::try_from(left.max(Duration::from_millis(1))).unwrap();
            let mut fds = [PollFd::new(self.master.as_fd(), PollFlags::POLLIN)];
            match poll(&mut fds, timeout) {
                Ok(0) | Err(Errno::EINTR) => continue,
                Ok(_) => {}
                Err(why) => return Err(why.into()),
            }
            match self.master.read(&mut bytes) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => return Ok(bytes[..n].to_vec()),
                Err(why)
                    if matches!(
                        why.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) => {}
                Err(why) => return Err(why),
            }
        }
    }

    pub(crate) fn settings(&self) -> Termios {
        tcgetattr(&self.slave).unwrap()
    }

    /// Closes the emulator's end, as a closed window does.
    pub(crate) fn hang_up(&mut self) {
        self.master = File::open("/dev/null").unwrap();
    }

    /// Resizes the terminal, as a window resized does.
    fn resize(&self, columns: u16, rows: u16) {
        let size = rustix::termios::Winsize {
            ws_row: rows,
            ws_col: columns,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        rustix::termios::tcsetwinsize(&self.master, size).unwrap();
    }
}

/// Whether two settings are the same. Darwin sets `PENDIN` when canonical
/// input resumes and clears it on input, so it is not compared there.
pub(crate) fn same_settings(one: &Termios, other: &Termios) -> bool {
    #[cfg(target_os = "macos")]
    {
        let settings = |mode: &Termios| {
            let mut raw = nix::libc::termios::from(mode.clone());
            raw.c_lflag &= !nix::libc::PENDIN;
            raw
        };
        settings(one) == settings(other)
    }
    #[cfg(not(target_os = "macos"))]
    {
        one == other
    }
}

#[test]
fn a_size_is_refused_where_no_screen_could_be_it() {
    assert_eq!(
        size_from(500, 1000),
        Some(Size {
            columns: 1000,
            rows: 500
        })
    );
    for (rows, columns) in [(0, 80), (24, 0), (501, 80), (24, 1001)] {
        assert_eq!(size_from(rows, columns), None, "{rows}x{columns}");
    }
}

#[test]
fn a_terminal_is_measured() {
    let pty = Pty::open();
    assert_eq!(
        measure(pty.slave.as_fd()),
        Some(Size {
            columns: 80,
            rows: 24
        })
    );
    pty.resize(108, 36);
    assert_eq!(
        measure(pty.slave.as_fd()),
        Some(Size {
            columns: 108,
            rows: 36
        })
    );
    let (pipe, _writer) = std::io::pipe().unwrap();
    assert_eq!(measure(pipe.as_fd()), None);
}

// Each stream a terminal is not enough: they must be one device.
#[test]
fn one_terminal_is_the_same_device_for_every_stream() {
    let (one, other) = (Pty::open(), Pty::open());
    let it = one.slave.as_fd();
    assert!(one_terminal(&[it, it, it]));
    assert!(!one_terminal(&[it, other.slave.as_fd(), it]));
    assert!(!one_terminal(&[it, it, one.master.as_fd()]));
    let (pipe, _writer) = std::io::pipe().unwrap();
    assert!(!one_terminal(&[it, pipe.as_fd(), it]));
    assert!(!one_terminal(&[]));
}

#[test]
fn the_screen_is_kept_from_streams_that_are_not_one_terminal_in_front() {
    let (one, other) = (Pty::open(), Pty::open());
    let it = one.slave.as_fd();
    let all = Facts {
        terminals: [true; 3],
        editable: true,
    };
    for stream in 0..3 {
        let mut terminals = [true; 3];
        terminals[stream] = false;
        let redirected = Facts { terminals, ..all };
        assert_eq!(screen(redirected, [it, it, it]), Err(Kept::Redirected));
    }
    let unsuited = Facts {
        editable: false,
        ..all
    };
    assert_eq!(screen(unsuited, [it, it, it]), Err(Kept::Unsuited));
    assert_eq!(screen(all, [it, other.slave.as_fd(), it]), Err(Kept::Apart));
    // The test's own process is not in front of a terminal it opened.
    assert!(!in_front(it));
    assert_eq!(screen(all, [it, it, it]), Err(Kept::Behind));
}

// A start that fails, here on a pipe, leaves nothing reading or sending.
#[test]
fn a_failed_start_changes_nothing() {
    let mut helper = Helper::start("fail");
    helper.until("a failed start changed nothing\r\n");
    assert_eq!(helper.ended(), WaitStatus::Exited(helper.pid, 0));
    assert!(helper.as_found());
}

/// Takes a pipe, which fails, in a helper: its signal handlers stay for life.
fn failed_start() {
    let (pipe, mut writer) = std::io::pipe().unwrap();
    let (send, events) = mpsc::channel();
    let modes = Modes {
        alternate_screen: true,
        hidden_cursor: true,
        paste: true,
        mouse: true,
    };
    let signals = Signals::start(mpsc::channel().0).unwrap();
    assert!(Taken::take(pipe.as_fd(), modes, &send, &signals).is_err());
    drop(send);
    writer.write_all(b"q").unwrap();
    drop(writer);
    assert_eq!(
        events.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    let mut left = [0_u8; 1];
    assert_eq!((&pipe).read(&mut left).unwrap(), 1);
    // The terminal is the shell's, which ends each line with \r\n itself.
    println!("a failed start changed nothing");
    std::process::exit(0);
}

/// Selects the isolated helper to run inside the test binary.
const HELPER: &str = "TELMONI_TERMINAL_HELPER";

/// What a helper writes on taking its terminal, and on giving it back.
const TAKEN: &str = "\x1b[?1049h\x1b[?25l\x1b[?2004h";
const GIVEN_BACK: &str = "\x1b[?2004l\x1b[?25h\x1b[?1049l";

/// Run again as a helper, this takes its terminal; else it does nothing.
#[test]
fn helper() {
    let Ok(how) = std::env::var(HELPER) else {
        return;
    };
    nix::unistd::setsid().unwrap();
    match how.as_str() {
        "fail" => failed_start(),
        "apart" => detached(),
        "own" => helping(),
        other => panic!("unknown helper {other}"),
    }
}

// A terminal inherited across setsid belongs to no session of the helper's.
fn detached() {
    let terminal = std::io::stdin();
    let it = terminal.as_fd();
    assert!(nix::unistd::tcgetpgrp(it).is_err());
    let (send, _events) = mpsc::channel();
    let signals = Signals::start(send.clone()).unwrap();
    assert!(Taken::take(it, Modes::default(), &send, &signals).is_err());
    let mut taken = Taken::take_for_test(it, Modes::default(), &send, &signals).unwrap();
    taken.give_back().unwrap();
    assert!(!taken.resume().unwrap());
    assert!(!taken.taken());
    taken.end().unwrap();
    std::process::exit(0);
}

#[test]
fn unknown_foreground_ownership_prevents_taking_and_retaking() {
    let mut helper = Helper::start("apart");
    assert_eq!(helper.ended(), WaitStatus::Exited(helper.pid, 0));
    assert!(helper.as_found());
}

/// Takes the terminal as the screen will and says what it is sent: `q` quits,
/// `p` panics, `b` stops behind another job, the signals act as for the screen.
fn helping() {
    #[cfg(target_os = "linux")]
    let terminal = {
        // Opened by its name in a session of its own, it is the session's terminal.
        let name = nix::unistd::ttyname(std::io::stdin().as_fd()).unwrap();
        let terminal = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(name)
            .unwrap();
        assert!(in_front(terminal.as_fd()), "in front of its own terminal");
        terminal
    };
    #[cfg(not(target_os = "linux"))]
    let terminal = File::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
    let facts = Facts {
        terminals: [true; 3],
        editable: true,
    };
    let it = terminal.as_fd();
    let found = screen(facts, [it, it, it]);
    let (send, events) = mpsc::channel();
    let modes = Modes {
        alternate_screen: true,
        hidden_cursor: true,
        paste: true,
        mouse: false,
    };
    let signals = Signals::start(send.clone()).unwrap();
    #[cfg(target_os = "linux")]
    let mut taken = Taken::take(it, modes, &send, &signals).unwrap();
    #[cfg(not(target_os = "linux"))]
    let mut taken = Taken::take_for_test(it, modes, &send, &signals).unwrap();
    say(&mut taken, &format!("screen {found:?}"));
    let size = taken.size();
    say(&mut taken, &format!("ready {}", shown_size(size)));
    for event in &events {
        match event {
            Event::Input(Received {
                input: Input::Key(Key::Char('z'), Held { ctrl: true, .. }),
                ..
            })
            | Event::Stopping => {
                let back = taken.suspend().unwrap();
                assert_eq!(back, taken.taken());
                if back {
                    let size = taken.size();
                    say(&mut taken, &format!("resumed true {}", shown_size(size)));
                }
            }
            Event::Continued => {
                // A hang-up sends SIGCONT too, and this event can arrive first.
                if let Err(why) = taken.resume() {
                    assert_eq!(tcgetattr(&terminal).unwrap_err(), Errno::EIO, "{why}");
                }
            }
            Event::Input(Received {
                input: Input::Key(Key::Char('q'), _),
                ..
            }) => {
                taken.end().unwrap();
                std::process::exit(0);
            }
            Event::Input(Received {
                input: Input::Key(Key::Char('p'), _),
                ..
            }) => panic!("a panic with the terminal taken"),
            #[cfg(target_os = "linux")]
            Event::Input(Received {
                input: Input::Key(Key::Char('b'), _),
                ..
            }) => {
                let found = behind(&mut taken, &terminal, facts, &signals);
                say(&mut taken, &found);
            }
            #[cfg(target_os = "linux")]
            Event::Input(Received {
                input: Input::Key(Key::Char('!'), _),
                ..
            }) => {
                taken.out().with_bound(Duration::from_millis(100));
                say(&mut taken, "short flush");
            }
            Event::Ending(ending) => {
                // A failed cleanup must not turn a terminating signal into a panic.
                let _ = taken.end();
                ending.end();
            }
            // EOF alone must not manufacture the SIGHUP the test expects.
            Event::Closed => {}
            _ if !taken.taken() => {}
            Event::Resized => {
                let size = taken.size();
                // A resize may be the last thing a terminal hung up on is sent.
                if let Err(why) = tell(&mut taken, &format!("resized {}", shown_size(size))) {
                    assert_eq!(tcgetattr(&terminal).unwrap_err(), Errno::EIO, "{why}");
                }
            }
            other => say(&mut taken, &shown(&other)),
        }
    }
}

/// Puts another job in front, as a shell does after Ctrl-Z, stops there until
/// continued as by `bg`, then comes back in front as by `fg`, saying what it found.
#[cfg(target_os = "linux")]
fn behind(taken: &mut Taken, terminal: &File, facts: Facts, signals: &Signals) -> String {
    use nix::sys::signal::{SigSet, SigmaskHow, pthread_sigmask};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut other = Command::new("/bin/cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let group = Pid::from_raw(i32::try_from(other.id()).unwrap());
    nix::unistd::tcsetpgrp(terminal, group).unwrap();
    let it = terminal.as_fd();
    let kept = screen(facts, [it, it, it]);
    // A SIGCONT following an external stop can find the terminal still taken.
    assert!(taken.taken());
    assert!(!taken.resume().unwrap());
    assert!(!taken.taken());
    let continued = taken.suspend().unwrap();
    let still_given_back = !taken.taken();
    let refused = Taken::take(it, Modes::default(), &mpsc::channel().0, signals).is_err();
    // Taking the front back from behind stops the process, but for SIGTTOU held off.
    let mut stops = SigSet::empty();
    stops.add(Signal::SIGTTOU);
    pthread_sigmask(SigmaskHow::SIG_BLOCK, Some(&stops), None).unwrap();
    nix::unistd::tcsetpgrp(terminal, nix::unistd::getpgrp()).unwrap();
    pthread_sigmask(SigmaskHow::SIG_UNBLOCK, Some(&stops), None).unwrap();
    drop(other.stdin.take());
    other.wait().unwrap();
    let in_front = taken.resume().unwrap();
    let after = format!("given back {still_given_back} refused {refused}");
    format!("behind {kept:?}, continued {continued} {after}, in front {in_front}")
}

fn say(taken: &mut Taken, line: &str) {
    tell(taken, line).unwrap();
}

fn tell(taken: &mut Taken, line: &str) -> std::io::Result<()> {
    let out = taken.out();
    write!(out, "{line}\r\n")?;
    out.flush()
}

/// An event as a helper writes it.
fn shown(event: &Event) -> String {
    match event {
        Event::Input(received) => match &received.input {
            Input::Key(key, held) => {
                let mut name = String::from("key ");
                for (on, modifier) in [
                    (held.ctrl, "ctrl-"),
                    (held.alt, "alt-"),
                    (held.shift, "shift-"),
                ] {
                    if on {
                        name.push_str(modifier);
                    }
                }
                match key {
                    Key::Char(c) => name.push(*c),
                    other => name.push_str(&format!("{other:?}").to_lowercase()),
                }
                name
            }
            Input::Paste(text) => format!("paste {text:?}"),
            other => format!("{other:?}").to_lowercase(),
        },
        other => format!("{other:?}").to_lowercase(),
    }
}

fn shown_size(size: Option<Size>) -> String {
    size.map_or_else(
        || "unmeasured".to_owned(),
        |size| format!("{}x{}", size.columns, size.rows),
    )
}

/// A helper running on a terminal of the test's own.
struct Helper {
    pty: Pty,
    original: Termios,
    pid: Pid,
    statuses: Receiver<WaitStatus>,
    /// All the helper wrote that was read, and how far into it was waited for.
    written: Vec<u8>,
    from: usize,
    ended: bool,
}

impl Helper {
    fn start(how: &str) -> Self {
        Self::on(Pty::open(), how)
    }

    fn on(pty: Pty, how: &str) -> Self {
        let original = pty.settings();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "terminal::tests::helper",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(HELPER, how)
            .stdin(pty.slave.try_clone().unwrap())
            .stdout(pty.slave.try_clone().unwrap())
            .stderr(pty.slave.try_clone().unwrap())
            .spawn()
            .unwrap();
        let pid = Pid::from_raw(i32::try_from(child.id()).unwrap());
        // Waited for by its id below: dropping the handle waits for nothing.
        drop(child);
        let (send, statuses) = mpsc::channel();
        std::thread::spawn(move || {
            loop {
                match waitpid(pid, Some(WaitPidFlag::WUNTRACED)) {
                    Ok(status @ (WaitStatus::Exited(..) | WaitStatus::Signaled(..))) => {
                        let _ = send.send(status);
                        return;
                    }
                    Ok(status) => {
                        if send.send(status).is_err() {
                            return;
                        }
                    }
                    Err(Errno::EINTR) => {}
                    Err(_) => return,
                }
            }
        });
        Self {
            pty,
            original,
            pid,
            statuses,
            written: Vec::new(),
            from: 0,
            ended: false,
        }
    }

    /// Waits, within [`WAIT`] in all, for the helper to write `needle` after
    /// what was last waited for.
    fn until(&mut self, needle: &str) {
        let deadline = Instant::now() + WAIT;
        loop {
            let seen = &self.written[self.from..];
            if let Some(at) = seen
                .windows(needle.len())
                .position(|part| part == needle.as_bytes())
            {
                self.from += at + needle.len();
                return;
            }
            let more = self.pty.read_by(deadline).unwrap_or_else(|why| {
                panic!(
                    "no {needle:?} in {:?}: {why}",
                    String::from_utf8_lossy(seen)
                )
            });
            self.written.extend(more);
        }
    }

    fn keys(&mut self, keys: &[u8]) {
        self.pty.master.write_all(keys).unwrap();
    }

    fn signal(&self, signal: Signal) {
        kill(self.pid, signal).unwrap();
    }

    /// The helper's next change of state, stopped or ended, within `left`.
    fn status_within(&mut self, left: Duration) -> WaitStatus {
        assert!(!left.is_zero(), "helper wait timed out");
        let status = self.statuses.recv_timeout(left).unwrap();
        if matches!(status, WaitStatus::Exited(..) | WaitStatus::Signaled(..)) {
            self.ended = true;
        }
        status
    }

    #[cfg(target_os = "linux")]
    fn status(&mut self) -> WaitStatus {
        self.status_within(WAIT)
    }

    /// Waits, within [`WAIT`] in all, for the helper to end, and says how.
    fn ended(&mut self) -> WaitStatus {
        let deadline = Instant::now() + WAIT;
        loop {
            let status = self.status_within(deadline.saturating_duration_since(Instant::now()));
            if self.ended {
                return status;
            }
        }
    }

    /// Whether the terminal's settings are those it had before the helper.
    fn as_found(&self) -> bool {
        same_settings(&self.pty.settings(), &self.original)
    }

    /// All the helper wrote that was read: wait first for its last write.
    fn all_written(&self) -> String {
        String::from_utf8_lossy(&self.written).into_owned()
    }
}

impl Drop for Helper {
    /// Kills a helper a failed test left running, and waits for it to be reaped.
    fn drop(&mut self) {
        if !self.ended && kill(self.pid, Signal::SIGKILL).is_ok() {
            let deadline = Instant::now() + WAIT;
            while let Some(left) = deadline.checked_duration_since(Instant::now()) {
                let Ok(status) = self.statuses.recv_timeout(left) else {
                    break;
                };
                if matches!(status, WaitStatus::Exited(..) | WaitStatus::Signaled(..)) {
                    break;
                }
            }
        }
    }
}

#[test]
fn a_taken_terminal_is_given_back_as_found() {
    let mut helper = Helper::start("own");
    helper.until("ready 80x24");
    assert!(!helper.as_found());
    helper.keys(b"q");
    assert_eq!(helper.ended(), WaitStatus::Exited(helper.pid, 0));
    assert!(helper.as_found());
    helper.until(GIVEN_BACK);
    let written = helper.all_written();
    let taken = written.find(TAKEN).unwrap();
    let ready = written.find("ready 80x24").unwrap();
    let given_back = written.rfind(GIVEN_BACK).unwrap();
    assert!(taken < ready && ready < given_back, "{written:?}");
}

#[test]
fn a_panic_gives_the_terminal_back() {
    let mut helper = Helper::start("own");
    helper.until("ready 80x24");
    helper.keys(b"p");
    assert_eq!(helper.ended(), WaitStatus::Exited(helper.pid, 101));
    assert!(helper.as_found());
    helper.until(GIVEN_BACK);
}

#[test]
fn keys_and_a_paste_split_across_writes_arrive_whole() {
    let mut helper = Helper::start("own");
    helper.until("ready 80x24");
    helper.keys(b"a");
    helper.until("key a\r\n");
    helper.keys(b"\x1b[200~one\r");
    helper.keys(b"two\x1b[20");
    helper.keys(b"1~");
    helper.until("paste \"one\\ntwo\"\r\n");
    helper.keys(b"\x03\x1b[1;5A");
    helper.until("key ctrl-c\r\n");
    helper.until("key ctrl-up\r\n");
    helper.keys(b"q");
    assert_eq!(helper.ended(), WaitStatus::Exited(helper.pid, 0));
    assert!(helper.as_found());
}

// SIGINT from outside is one event, apart from Ctrl-C at the terminal.
#[test]
fn an_outside_interrupt_arrives_once() {
    let mut helper = Helper::start("own");
    helper.until("ready 80x24");
    for _ in 0..2 {
        helper.signal(Signal::SIGINT);
        helper.until("interrupted\r\n");
        helper.keys(b"\x03");
        helper.until("key ctrl-c\r\n");
    }
    helper.keys(b"q");
    assert_eq!(helper.ended(), WaitStatus::Exited(helper.pid, 0));
    helper.until(GIVEN_BACK);
    let written = helper.all_written();
    assert_eq!(written.matches("interrupted\r\n").count(), 2);
    assert_eq!(written.matches("key ctrl-c\r\n").count(), 2);
    assert!(helper.as_found());
}

#[test]
fn termination_gives_the_terminal_back_and_ends_by_its_signal() {
    for signal in [Signal::SIGTERM, Signal::SIGHUP] {
        let mut helper = Helper::start("own");
        helper.until("ready 80x24");
        helper.signal(signal);
        assert_eq!(
            helper.ended(),
            WaitStatus::Signaled(helper.pid, signal, false)
        );
        assert!(helper.as_found(), "{signal}");
        helper.until(GIVEN_BACK);
    }
}

// A key that ends a sequence late is dropped with what follows, never read as an answer.
#[test]
fn the_rest_of_a_sequence_that_comes_late_is_not_read_as_keys() {
    for split in [2, 4] {
        let mut helper = Helper::start("own");
        helper.until("ready 80x24");
        let (start, tail) = b"\x1b[200~one\ryes\r\x1b[201~".split_at(split);
        helper.keys(start);
        helper.until("lost\r\n");
        helper.keys(tail);
        only_interrupts_pass(helper);
    }
}

fn only_interrupts_pass(mut helper: Helper) {
    for _ in 0..2 {
        helper.keys(b"yes\r\x03");
        helper.until("key ctrl-c\r\n");
    }
    helper.signal(Signal::SIGTERM);
    assert_eq!(
        helper.ended(),
        WaitStatus::Signaled(helper.pid, Signal::SIGTERM, false)
    );
    helper.until(GIVEN_BACK);
    let written = helper.all_written();
    assert_eq!(written.matches("lost\r\n").count(), 1, "{written:?}");
    assert_eq!(written.matches("key ").count(), 2, "{written:?}");
    assert!(!written.contains("paste "), "{written:?}");
    assert!(helper.as_found());
}

// Below needs a controlling terminal, proved only on Linux for a session leader.

#[cfg(target_os = "linux")]
#[test]
fn stalled_cleanup_still_ends_by_the_terminating_signal() {
    use nix::sys::termios::{FlowArg, tcflow};

    for signal in [Signal::SIGTERM, Signal::SIGHUP] {
        let mut helper = Helper::start("own");
        helper.until("ready 80x24");
        helper.keys(b"!");
        helper.until("short flush\r\n");
        tcflow(&helper.pty.slave, FlowArg::TCOOFF).unwrap();
        helper.signal(signal);
        assert_eq!(
            helper.ended(),
            WaitStatus::Signaled(helper.pid, signal, false)
        );
        assert!(helper.as_found());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn continuing_does_not_restore_trust_in_lost_input() {
    let mut helper = Helper::start("own");
    helper.until("ready 80x24");
    helper.keys(b"\x1b[20\r");
    helper.until("lost\r\n");
    helper.signal(Signal::SIGTSTP);
    assert_eq!(
        helper.status(),
        WaitStatus::Stopped(helper.pid, Signal::SIGSTOP)
    );
    assert!(helper.as_found());
    helper.signal(Signal::SIGCONT);
    helper.until("resumed true 80x24\r\n");
    only_interrupts_pass(helper);
}

#[cfg(target_os = "linux")]
#[test]
fn an_unmeasured_terminal_cannot_show_the_screen() {
    for (columns, rows) in [(80, 0), (0, 24), (1001, 24), (80, 501)] {
        let pty = Pty::open();
        pty.resize(columns, rows);
        let mut helper = Helper::on(pty, "own");
        helper.until("screen Err(Unmeasured)");
        helper.until("ready unmeasured");
        helper.keys(b"q");
        assert_eq!(helper.ended(), WaitStatus::Exited(helper.pid, 0));
        assert!(helper.as_found());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_controlling_terminal_is_the_screens_and_is_measured_on_resize() {
    let mut helper = Helper::start("own");
    helper.until("screen Ok(Size { columns: 80, rows: 24 })");
    helper.until("ready 80x24");
    // The system signals the resize: the test sends none.
    helper.pty.resize(108, 36);
    helper.until("resized 108x36\r\n");
    helper.signal(Signal::SIGWINCH);
    helper.until("resized 108x36\r\n");
    helper.keys(b"q");
    assert_eq!(helper.ended(), WaitStatus::Exited(helper.pid, 0));
    assert!(helper.as_found());
}

// Ctrl-Z and SIGTSTP each give the terminal back before the process stops.
#[cfg(target_os = "linux")]
#[test]
fn a_stop_gives_the_terminal_back_until_continued() {
    let mut helper = Helper::start("own");
    helper.until("ready 80x24");
    for stop in [Some(b"\x1a"), None] {
        match stop {
            Some(key) => helper.keys(key),
            None => helper.signal(Signal::SIGTSTP),
        }
        assert_eq!(
            helper.status(),
            WaitStatus::Stopped(helper.pid, Signal::SIGSTOP)
        );
        assert!(helper.as_found());
        helper.signal(Signal::SIGCONT);
        helper.until("resumed true 80x24\r\n");
        assert!(!helper.as_found());
    }
    helper.keys(b"q");
    assert_eq!(helper.ended(), WaitStatus::Exited(helper.pid, 0));
    assert!(helper.as_found());
}

// Continued behind another job, as after `bg`, the process leaves the terminal to it.
#[cfg(target_os = "linux")]
#[test]
fn a_process_continued_behind_its_terminal_does_not_take_it() {
    let mut helper = Helper::start("own");
    helper.until("ready 80x24");
    helper.keys(b"b");
    assert_eq!(
        helper.status(),
        WaitStatus::Stopped(helper.pid, Signal::SIGSTOP)
    );
    assert!(helper.as_found());
    helper.signal(Signal::SIGCONT);
    helper.until(
        "behind Err(Behind), continued false given back true refused true, in front true\r\n",
    );
    assert!(!helper.as_found());
    helper.keys(b"q");
    assert_eq!(helper.ended(), WaitStatus::Exited(helper.pid, 0));
    assert!(helper.as_found());
}

#[cfg(target_os = "linux")]
#[test]
fn a_hang_up_ends_by_its_signal() {
    let mut helper = Helper::start("own");
    helper.until("ready 80x24");
    helper.pty.hang_up();
    assert_eq!(
        helper.ended(),
        WaitStatus::Signaled(helper.pid, Signal::SIGHUP, false)
    );
}

// A split paste, an interrupt, a resize and a stop in order, then as found.
#[cfg(target_os = "linux")]
#[test]
fn a_split_paste_an_interrupt_a_resize_and_a_stop_in_order() {
    let mut helper = Helper::start("own");
    helper.until("ready 80x24");
    helper.keys(b"\x1b[200~split ");
    helper.keys(b"paste\x1b[201~");
    helper.until("paste \"split paste\"\r\n");
    helper.keys(b"\x03");
    helper.until("key ctrl-c\r\n");
    helper.signal(Signal::SIGINT);
    helper.until("interrupted\r\n");
    helper.pty.resize(100, 30);
    helper.until("resized 100x30\r\n");
    helper.keys(b"\x1a");
    assert_eq!(
        helper.status(),
        WaitStatus::Stopped(helper.pid, Signal::SIGSTOP)
    );
    assert!(helper.as_found());
    helper.signal(Signal::SIGCONT);
    helper.until("resumed true 100x30\r\n");
    helper.keys(b"q");
    assert_eq!(helper.ended(), WaitStatus::Exited(helper.pid, 0));
    assert!(helper.as_found());
}
