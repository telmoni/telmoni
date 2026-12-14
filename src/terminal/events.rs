//! The terminal's input and the process's signals as one stream of events,
//! each from a thread of its own that stops within a bound.

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::fcntl::OFlag;
use nix::sys::signal::Signal;

use super::input::{Decoder, ESC_WAIT, PASTE_MOST, Received};

/// What the terminal and the process were sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    Input(Received),
    /// SIGWINCH: the terminal may have another size, to be measured.
    Resized,
    /// SIGINT from outside. Ctrl-C at the screen arrives as a key.
    Interrupted,
    /// SIGTSTP from outside. Ctrl-Z at the screen arrives as a key.
    Stopping,
    /// The process was continued after a stop.
    Continued,
    /// SIGTERM or SIGHUP: the caller gives the terminal back, then ends.
    Ending(Ending),
    /// The terminal has gone.
    Closed,
    /// Reading the terminal failed.
    Failed(String),
}

/// A signal that ends the process once the terminal is given back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ending {
    Terminated,
    HungUp,
}

impl Ending {
    /// Ends the process by its signal, the handler put back to the default
    /// first, so its parent sees it killed as if nothing had caught it.
    pub(crate) fn end(self) -> ! {
        let signal = match self {
            Self::Terminated => Signal::SIGTERM,
            Self::HungUp => Signal::SIGHUP,
        } as i32;
        // Returns only for a signal its table lacks, which neither is.
        let _ = signal_hook::low_level::emulate_default_handler(signal);
        std::process::exit(128 + signal)
    }
}

/// How long stopping or pausing a thread waits for it.
pub(crate) const BOUND: Duration = Duration::from_secs(2);

/// Reads that come back empty sooner than a read waits: the terminal has gone.
const GONE_AFTER: usize = 3;

/// What the reader is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    Running,
    /// Asked to pause: it does at its next read.
    Pausing,
    Paused,
    Stopping,
}

type Shared = Arc<(Mutex<Reading>, Condvar)>;

/// The thread reading the terminal. ⚠ Start it only on a terminal a guard
/// took: it relies on the guard's timed read to notice a pause or a stop.
pub(crate) struct Reader {
    shared: Shared,
    ended: Receiver<()>,
    thread: Option<JoinHandle<()>>,
}

impl Reader {
    pub(crate) fn start(terminal: OwnedFd, events: Sender<Event>) -> std::io::Result<Self> {
        let shared: Shared = Arc::new((Mutex::new(Reading::Running), Condvar::new()));
        let (done, ended) = mpsc::channel();
        let theirs = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("terminal input".into())
            .spawn(move || {
                let _done = Done(done);
                read(&terminal, &theirs, &events);
            })?;
        Ok(Self {
            shared,
            ended,
            thread: Some(thread),
        })
    }

    /// Stops reading until `resume`, as a read in the shell's mode waits for
    /// a whole line. Whether it paused within `bound`.
    pub(crate) fn pause(&self, bound: Duration) -> bool {
        let (lock, changed) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if *state == Reading::Running {
            *state = Reading::Pausing;
        }
        let deadline = Instant::now() + bound;
        while *state == Reading::Pausing {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            (state, _) = changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *state == Reading::Paused
    }

    pub(crate) fn resume(&self) {
        self.set(Reading::Running);
    }

    /// Stops the thread: whether it ended within `bound`. One that did not
    /// is left to end at its next read.
    pub(crate) fn stop(mut self, bound: Duration) -> bool {
        self.set(Reading::Stopping);
        let ended = self.ended.recv_timeout(bound).is_ok();
        if ended && let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        ended
    }

    fn set(&self, wanted: Reading) {
        let (lock, changed) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if *state != Reading::Stopping {
            *state = wanted;
        }
        changed.notify_all();
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.set(Reading::Stopping);
    }
}

/// Ends a sequence a failed flush cut off, so the next is read from its start.
const CANCEL: u8 = 0x18;

/// Writes to the terminal, kept until a flush that gives up within its bound
/// and drops the rest: nothing is written late to a terminal that stalled.
pub(crate) struct Bounded {
    /// ⚠ Opened anew and never waiting: the shell shares the streams' own.
    out: File,
    kept: Vec<u8>,
    bound: Duration,
    /// Whether a flush failed partway, perhaps inside a sequence.
    cut: bool,
}

impl Bounded {
    /// Opens `terminal` by its name to write to: fails where it has none.
    pub(crate) fn open(terminal: BorrowedFd<'_>, bound: Duration) -> std::io::Result<Self> {
        let name = nix::unistd::ttyname(terminal)?;
        let out = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags((OFlag::O_NONBLOCK | OFlag::O_NOCTTY).bits())
            .open(name)?;
        Ok(Self {
            out,
            kept: Vec::new(),
            bound,
            cut: false,
        })
    }
}

impl Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.kept.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.kept.is_empty() {
            return Ok(());
        }
        let mut job = std::mem::take(&mut self.kept);
        if self.cut {
            job.insert(0, CANCEL);
        }
        let deadline = Instant::now() + self.bound;
        let mut rest = job.as_slice();
        while !rest.is_empty() {
            let failed = match self.out.write(rest) {
                Ok(0) => std::io::ErrorKind::WriteZero.into(),
                Ok(written) => {
                    self.cut = true;
                    rest = rest.get(written..).unwrap_or_default();
                    continue;
                }
                Err(why) if why.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(why) if why.kind() == std::io::ErrorKind::WouldBlock => {
                    if writable_by(&self.out, deadline)? {
                        continue;
                    }
                    std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "the terminal stopped taking what is written to it",
                    )
                }
                Err(why) => why,
            };
            return Err(failed);
        }
        self.cut = false;
        Ok(())
    }
}

/// Waits until `out` takes writes again, false once `deadline` passes first.
/// A hang-up also wakes it, for the next write to report.
fn writable_by(out: &File, deadline: Instant) -> std::io::Result<bool> {
    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        // Rounded up, so a wait under a millisecond does not spin.
        let wait =
            PollTimeout::try_from(left + Duration::from_micros(999)).unwrap_or(PollTimeout::MAX);
        let mut fds = [PollFd::new(out.as_fd(), PollFlags::POLLOUT)];
        match poll(&mut fds, wait) {
            Ok(0) | Err(Errno::EINTR) => {}
            Ok(_) => return Ok(true),
            Err(why) => return Err(why.into()),
        }
    }
}

/// Says the thread has ended, however it ends.
struct Done(Sender<()>);

impl Drop for Done {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

/// Reads keys until asked to stop or the terminal goes.
fn read(terminal: &OwnedFd, shared: &Shared, events: &Sender<Event>) {
    let mut decoder = Decoder::new(ESC_WAIT, PASTE_MOST);
    let mut buffer = [0_u8; 1024];
    let mut quick = 0;
    loop {
        match wait_to_read(shared) {
            Waited::Stop => return,
            // Half a key or a paste from before the pause is not joined after it.
            Waited::Paused => decoder = Decoder::new(ESC_WAIT, PASTE_MOST),
            Waited::No => {}
        }
        let began = Instant::now();
        let read = nix::unistd::read(terminal.as_fd(), &mut buffer);
        // Timed once read: a read may have waited most of an Esc's deadline.
        let at = Instant::now();
        let received = match read {
            Ok(0) => {
                // A read that returns at once with nothing has no terminal left.
                quick = if at.duration_since(began) < Duration::from_millis(50) {
                    quick + 1
                } else {
                    0
                };
                if quick >= GONE_AFTER {
                    let _ = send_all(events, decoder.closed(at));
                    let _ = events.send(Event::Closed);
                    return;
                }
                Vec::new()
            }
            Ok(read) => {
                quick = 0;
                decoder.feed(buffer.get(..read).unwrap_or_default(), at)
            }
            Err(Errno::EINTR | Errno::EAGAIN) => Vec::new(),
            Err(Errno::EIO) => {
                let _ = send_all(events, decoder.closed(at));
                let _ = events.send(Event::Closed);
                return;
            }
            Err(why) => {
                let _ = events.send(Event::Failed(why.desc().to_owned()));
                return;
            }
        };
        if !send_all(events, received) || !send_all(events, decoder.waited(at)) {
            return;
        }
    }
}

/// Whether the reader waited before its next read.
enum Waited {
    No,
    Paused,
    Stop,
}

/// Waits while the reader is paused.
fn wait_to_read(shared: &Shared) -> Waited {
    let (lock, changed) = &**shared;
    let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
    let mut waited = Waited::No;
    loop {
        match *state {
            Reading::Running => return waited,
            Reading::Stopping => return Waited::Stop,
            Reading::Pausing | Reading::Paused => {
                *state = Reading::Paused;
                waited = Waited::Paused;
                changed.notify_all();
                state = changed.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        }
    }
}

/// Sends each input: whether anyone still listens.
fn send_all(events: &Sender<Event>, received: Vec<Received>) -> bool {
    received
        .into_iter()
        .all(|received| events.send(Event::Input(received)).is_ok())
}

/// The thread waiting for signals. ⚠ Its handlers stay for the process's life,
/// so keep it that long and act on its events: none ends the process itself.
pub(crate) struct Signals {
    stopping: Arc<AtomicBool>,
}

impl Signals {
    /// Starts waiting for signals: their handlers are in place when this
    /// returns. Start it before the terminal is taken, so none ends it taken.
    pub(crate) fn start(events: Sender<Event>) -> std::io::Result<Self> {
        let stopping = Arc::new(AtomicBool::new(false));
        let (ready, set) = mpsc::channel();
        let theirs = Arc::clone(&stopping);
        std::thread::Builder::new()
            .name("terminal signals".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(why) => {
                        let _ = ready.send(Err(why));
                        return;
                    }
                };
                runtime.block_on(wait_for_signals(&events, &theirs, &ready));
            })?;
        match set.recv_timeout(BOUND) {
            Ok(Ok(())) => Ok(Self { stopping }),
            Ok(Err(why)) => Err(why),
            Err(_) => {
                stopping.store(true, Ordering::Release);
                Err(std::io::Error::other("the signal thread did not start"))
            }
        }
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
    }
}

/// Sends each signal as an event until told to stop. Coalesced, as the
/// runtime delivers signals: two of one kind close together may be one.
async fn wait_for_signals(
    events: &Sender<Event>,
    stopping: &AtomicBool,
    ready: &Sender<std::io::Result<()>>,
) {
    use tokio::signal::unix::{SignalKind, signal};
    let kinds = [
        SignalKind::window_change(),
        SignalKind::interrupt(),
        SignalKind::from_raw(Signal::SIGTSTP as i32),
        SignalKind::from_raw(Signal::SIGCONT as i32),
        SignalKind::terminate(),
        SignalKind::hangup(),
    ];
    let mut set = Vec::with_capacity(kinds.len());
    for kind in kinds {
        match signal(kind) {
            Ok(handler) => set.push(handler),
            Err(why) => {
                let _ = ready.send(Err(why));
                return;
            }
        }
    }
    let Ok(
        [
            mut resize,
            mut interrupt,
            mut stop,
            mut cont,
            mut terminate,
            mut hangup,
        ],
    ) = <[_; 6]>::try_from(set)
    else {
        return;
    };
    if ready.send(Ok(())).is_err() {
        return;
    }
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        let event = tokio::select! {
            Some(()) = resize.recv() => Event::Resized,
            Some(()) = interrupt.recv() => Event::Interrupted,
            Some(()) = stop.recv() => Event::Stopping,
            Some(()) = cont.recv() => Event::Continued,
            Some(()) = terminate.recv() => Event::Ending(Ending::Terminated),
            Some(()) = hangup.recv() => Event::Ending(Ending::HungUp),
            _ = tick.tick() => {
                if stopping.load(Ordering::Acquire) {
                    return;
                }
                continue;
            }
        };
        if events.send(event).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;
    use crate::terminal::guard::{Guard, Modes};
    use crate::terminal::input::{Held, Input, Key, ctrl};
    use crate::terminal::tests::{Pty, same_settings};

    fn next_input(events: &Receiver<Event>) -> Input {
        match events.recv_timeout(Duration::from_secs(8)).unwrap() {
            Event::Input(received) => received.input,
            other => panic!("{other:?} in place of an input"),
        }
    }

    #[test]
    fn keys_are_read_and_a_paused_reader_reads_none() {
        let mut pty = Pty::open();
        let guard = Guard::take(pty.slave.as_fd(), std::io::sink(), Modes::default()).unwrap();
        let (send, events) = mpsc::channel();
        let reader = Reader::start(pty.slave.try_clone().unwrap().into(), send).unwrap();

        pty.master.write_all(b"a\x03\x1b[A").unwrap();
        assert_eq!(
            next_input(&events),
            Input::Key(Key::Char('a'), Held::default())
        );
        assert_eq!(next_input(&events), ctrl('c'));
        assert_eq!(next_input(&events), Input::Key(Key::Up, Held::default()));

        assert!(reader.pause(BOUND));
        pty.master.write_all(b"b").unwrap();
        reader.resume();
        assert_eq!(
            next_input(&events),
            Input::Key(Key::Char('b'), Held::default())
        );

        // A lone Esc is a key once its deadline passes.
        pty.master.write_all(b"\x1b").unwrap();
        assert_eq!(next_input(&events), Input::Key(Key::Esc, Held::default()));

        // Paused until stopped, it read nothing: what was typed is still there.
        assert!(reader.pause(BOUND));
        pty.master.write_all(b"c").unwrap();
        assert!(reader.stop(BOUND));
        assert!(events.try_iter().next().is_none());
        let mut left = [0_u8; 1];
        assert_eq!(nix::unistd::read(pty.slave.as_fd(), &mut left), Ok(1));
        assert_eq!(&left, b"c");
        drop(guard);
    }

    // Half a sequence from before a pause is not joined with keys after it.
    #[test]
    fn a_pause_forgets_half_a_sequence() {
        let mut pty = Pty::open();
        let guard = Guard::take(pty.slave.as_fd(), std::io::sink(), Modes::default()).unwrap();
        let (send, events) = mpsc::channel();
        let reader = Reader::start(pty.slave.try_clone().unwrap().into(), send).unwrap();
        // Once `a` is read, so is the paste's opening written with it.
        pty.master.write_all(b"a\x1b[200~half").unwrap();
        assert_eq!(
            next_input(&events),
            Input::Key(Key::Char('a'), Held::default())
        );
        assert!(reader.pause(BOUND));
        pty.master.write_all(b"y").unwrap();
        reader.resume();
        assert_eq!(
            next_input(&events),
            Input::Key(Key::Char('y'), Held::default())
        );
        assert!(reader.stop(BOUND));
        drop(guard);
    }

    #[test]
    fn a_terminal_that_goes_closes_the_reader() {
        let mut pty = Pty::open();
        let guard = Guard::take(pty.slave.as_fd(), std::io::sink(), Modes::default()).unwrap();
        let (send, events) = mpsc::channel();
        let reader = Reader::start(pty.slave.try_clone().unwrap().into(), send).unwrap();
        pty.hang_up();
        loop {
            match events.recv_timeout(Duration::from_secs(8)).unwrap() {
                Event::Closed => break,
                Event::Input(_) => {}
                other => panic!("{other:?} before the reader closed"),
            }
        }
        assert!(reader.stop(BOUND));
        drop(guard);
    }

    const ALL: Modes = Modes {
        alternate_screen: true,
        hidden_cursor: true,
        paste: true,
        mouse: true,
    };
    const GIVEN_BACK: &[u8] = b"\x1b[?1006l\x1b[?1000l\x1b[?2004l\x1b[?25h\x1b[?1049l";

    // A stalled flush times out, nothing is written late, and a cut frame is cancelled.
    #[test]
    fn a_terminal_that_stops_reading_fails_a_flush_within_its_bound() {
        let pty = Pty::open();
        let original = pty.settings();
        let bound = Duration::from_millis(200);
        let out = Bounded::open(pty.slave.as_fd(), bound).unwrap();
        let mut guard = Guard::take(pty.slave.as_fd(), out, ALL).unwrap();
        let began = Instant::now();
        guard.out().write_all(&vec![b'x'; 1 << 20]).unwrap();
        let failed = guard.out().flush().unwrap_err();
        assert_eq!(failed.kind(), std::io::ErrorKind::TimedOut);
        assert!(began.elapsed() < BOUND, "{:?}", began.elapsed());
        // The pty may free a little room meanwhile, so giving back may fit.
        if let Err(why) = guard.release() {
            assert_eq!(why.kind(), std::io::ErrorKind::TimedOut);
        }
        assert!(same_settings(&pty.settings(), &original));

        let mut emulator = pty.master.try_clone().unwrap();
        let (send, read) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = [0_u8; 4096];
            while let Ok(n) = emulator.read(&mut bytes) {
                if n == 0 || send.send(bytes[..n].to_vec()).is_err() {
                    return;
                }
            }
        });
        guard.release().unwrap();
        let mut seen = Vec::new();
        let ending = [&[CANCEL][..], GIVEN_BACK].concat();
        while !seen.ends_with(&ending) {
            seen.extend(read.recv_timeout(Duration::from_secs(8)).unwrap());
        }
        // Only the start of the stalled frame was written: the rest was dropped.
        assert!(seen.len() < 1 << 20, "{}", seen.len());
        drop(guard);
        assert!(read.recv_timeout(Duration::from_millis(300)).is_err());
    }

    #[test]
    fn what_is_written_reaches_the_terminal_at_a_flush() {
        let mut pty = Pty::open();
        let mut out = Bounded::open(pty.slave.as_fd(), BOUND).unwrap();
        out.write_all(b"one ").unwrap();
        out.write_all(b"two").unwrap();
        out.flush().unwrap();
        out.flush().unwrap();
        let mut read = [0_u8; 7];
        pty.master.read_exact(&mut read).unwrap();
        assert_eq!(&read, b"one two");
    }
}
