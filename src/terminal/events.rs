//! The terminal's input and the process's signals as one stream of events,
//! each from a thread of its own that stops within a bound.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::fcntl::OFlag;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::signal::{SigSet, Signal};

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

/// How long to wait for a thread to start or stop, or for a flush.
pub(crate) const BOUND: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    Running,
    Paused,
    Resuming,
    Stopping,
}

/// Only the nonblocking read itself holds the lock. Waiting for input,
/// decoding it and sending it must never hold up terminal restoration.
pub(crate) struct Reader {
    state: Arc<Mutex<Reading>>,
    wake: UnixStream,
    ended: Receiver<()>,
}

impl Reader {
    pub(crate) fn start(terminal: OwnedFd, events: Sender<Event>) -> std::io::Result<Self> {
        let state = Arc::new(Mutex::new(Reading::Running));
        let (done, ended) = mpsc::channel();
        let (wake, control) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        let theirs = Arc::clone(&state);
        std::thread::Builder::new()
            .name("terminal input".into())
            .spawn(move || {
                let mut blocked = SigSet::empty();
                // A foreground switch must not stop the job in raw mode.
                blocked.add(Signal::SIGTTIN);
                let result = blocked
                    .thread_block()
                    .and_then(|()| read(&terminal, &control, &theirs, &events));
                if let Err(why) = result {
                    let _ = events.send(Event::Failed(why.desc().to_owned()));
                }
                drop(terminal);
                drop(events);
                let _ = done.send(());
            })?;
        Ok(Self { state, wake, ended })
    }

    /// Revokes even a read whose poll has returned but which has not started.
    pub(crate) fn pause(&self) {
        self.set(Reading::Paused);
    }

    pub(crate) fn resume(&self) {
        self.set(Reading::Resuming);
    }

    /// Once stopped it cannot read again, even if the thread exits late.
    pub(crate) fn stop(self, bound: Duration) -> bool {
        self.set(Reading::Stopping);
        self.ended.recv_timeout(bound).is_ok()
    }

    fn set(&self, wanted: Reading) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if *state == Reading::Stopping || (wanted == Reading::Resuming && *state != Reading::Paused)
        {
            return;
        }
        *state = wanted;
        drop(state);
        // A full socket already has a wake pending.
        let _ = (&self.wake).write_all(&[1]);
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.set(Reading::Stopping);
    }
}

/// A private descriptor keeps nonblocking I/O off the shell's streams.
pub(super) fn open(
    terminal: BorrowedFd<'_>,
    options: &mut std::fs::OpenOptions,
) -> std::io::Result<File> {
    let name = nix::unistd::ttyname(terminal)?;
    let file = options
        .custom_flags((OFlag::O_NONBLOCK | OFlag::O_NOCTTY).bits())
        .open(name)?;
    if !super::one_terminal(&[terminal, file.as_fd()]) {
        return Err(std::io::Error::other(
            "the terminal changed while opening it",
        ));
    }
    Ok(file)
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
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn with_bound(&mut self, bound: Duration) {
        self.bound = bound;
    }

    /// Opens `terminal` by its name to write to: fails where it has none.
    pub(crate) fn open(terminal: BorrowedFd<'_>, bound: Duration) -> std::io::Result<Self> {
        let out = open(terminal, std::fs::OpenOptions::new().write(true))?;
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
        let deadline = Instant::now() + self.bound;
        let mut job = std::mem::take(&mut self.kept);
        if self.cut {
            job.insert(0, CANCEL);
        }
        let mut rest = job.as_slice();
        while !rest.is_empty() {
            if Instant::now() >= deadline {
                return Err(stalled());
            }
            let failed = match self.out.write(rest) {
                Ok(0) => std::io::ErrorKind::WriteZero.into(),
                Ok(written) => {
                    self.cut = true;
                    rest = rest.get(written..).unwrap_or_default();
                    continue;
                }
                Err(why) if why.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(why) if why.kind() == std::io::ErrorKind::WouldBlock => {
                    writable_by(&self.out, deadline)?;
                    continue;
                }
                Err(why) => why,
            };
            return Err(failed);
        }
        self.cut = false;
        Ok(())
    }
}

fn stalled() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "the terminal stopped taking what is written to it",
    )
}

/// Waits for room without extending the deadline on a signal or a short write.
fn writable_by(out: &File, deadline: Instant) -> std::io::Result<()> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(stalled());
        }
        let mut fds = [PollFd::new(out.as_fd(), PollFlags::POLLOUT)];
        match poll(&mut fds, timeout(left)) {
            Ok(0) | Err(Errno::EINTR) => continue,
            Err(why) => return Err(why.into()),
            Ok(_) => {}
        }
        let [fd] = fds;
        let ready = fd.revents().unwrap_or_else(PollFlags::empty);
        if ready.intersects(PollFlags::POLLERR | PollFlags::POLLHUP | PollFlags::POLLNVAL) {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        if ready.contains(PollFlags::POLLOUT) {
            return Ok(());
        }
    }
}

/// Round up fractional milliseconds so the last wait cannot spin.
fn timeout(left: Duration) -> PollTimeout {
    PollTimeout::try_from(left.as_nanos().div_ceil(1_000_000)).unwrap_or(PollTimeout::MAX)
}

/// Polling grants no right to read: pause and stop can intervene.
fn read(
    terminal: &OwnedFd,
    mut control: &UnixStream,
    state: &Mutex<Reading>,
    events: &Sender<Event>,
) -> nix::Result<()> {
    let mut decoder = Decoder::new(ESC_WAIT, PASTE_MOST);
    let mut buffer = [0_u8; 1024];
    let mut paused = false;
    loop {
        let mut fds = [
            PollFd::new(control.as_fd(), PollFlags::POLLIN),
            PollFd::new(terminal.as_fd(), PollFlags::POLLIN),
        ];
        let wait = if paused {
            None
        } else {
            decoder
                .deadline()
                .map(|end| timeout(end.saturating_duration_since(Instant::now())))
        };
        let watch = if paused {
            let [wake, _] = &mut fds;
            std::slice::from_mut(wake)
        } else {
            fds.as_mut_slice()
        };
        match poll(watch, wait) {
            Ok(_) => {}
            Err(Errno::EINTR) => continue,
            Err(why) => return Err(why),
        }
        let [wake, input] = fds;
        if wake.any().unwrap_or(false) {
            match control.read(&mut [0; 64]) {
                Ok(0) => return Ok(()),
                Err(why) if why.kind() == std::io::ErrorKind::Interrupted => continue,
                _ => {}
            }
        }
        let mut current = state.lock().unwrap_or_else(PoisonError::into_inner);
        match *current {
            Reading::Stopping => return Ok(()),
            Reading::Paused => {
                paused = true;
                continue;
            }
            Reading::Resuming => {
                *current = Reading::Running;
                drop(current);
                paused = false;
                if !send_all(events, decoder.paused(Instant::now())) {
                    return Ok(());
                }
                continue;
            }
            Reading::Running => {}
        }
        let got = input
            .any()
            .unwrap_or(false)
            .then(|| nix::unistd::read(terminal, &mut buffer));
        let at = Instant::now();
        drop(current);
        let received = match got {
            None | Some(Err(Errno::EINTR | Errno::EAGAIN)) => decoder.waited(at),
            Some(Ok(0) | Err(Errno::EIO)) => {
                let _ = send_all(events, decoder.closed(at));
                let _ = events.send(Event::Closed);
                return Ok(());
            }
            Some(Ok(n)) => decoder.feed(buffer.get(..n).unwrap_or_default(), at),
            Some(Err(why)) => return Err(why),
        };
        if !send_all(events, received) {
            return Ok(());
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

    use super::*;
    use crate::terminal::guard::{Guard, Modes};
    use crate::terminal::input::{Held, Input, Key, ctrl};
    use crate::terminal::tests::{Pty, same_settings};

    fn start_reader(pty: &Pty) -> (Reader, Receiver<Event>) {
        let (send, events) = mpsc::channel();
        let input = open(pty.slave.as_fd(), std::fs::OpenOptions::new().read(true)).unwrap();
        (Reader::start(input.into(), send).unwrap(), events)
    }

    fn next_input(events: &Receiver<Event>) -> Input {
        match events.recv_timeout(Duration::from_secs(8)).unwrap() {
            Event::Input(received) => received.input,
            other => panic!("{other:?} in place of an input"),
        }
    }

    #[test]
    fn keys_are_read_and_a_paused_reader_reads_none() {
        let mut pty = Pty::open();
        let guard =
            Guard::take_for_test(pty.slave.as_fd(), std::io::sink(), Modes::default()).unwrap();
        let (reader, events) = start_reader(&pty);

        pty.master.write_all(b"a\x03\x1b[A").unwrap();
        assert_eq!(
            next_input(&events),
            Input::Key(Key::Char('a'), Held::default())
        );
        assert_eq!(next_input(&events), ctrl('c'));
        assert_eq!(next_input(&events), Input::Key(Key::Up, Held::default()));

        reader.pause();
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
        reader.pause();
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
    fn a_pause_refuses_the_rest_of_a_paste() {
        let (pipe, mut writer) = std::io::pipe().unwrap();
        rustix::io::ioctl_fionbio(&pipe, true).unwrap();
        let (send, events) = mpsc::channel();
        // Queue one small write before the reader starts so it reads the whole opener.
        writer.write_all(b"a\x1b[200~half").unwrap();
        let reader = Reader::start(pipe.into(), send).unwrap();
        assert_eq!(
            next_input(&events),
            Input::Key(Key::Char('a'), Held::default())
        );
        reader.pause();
        writer.write_all(b"yes\r\x1b[201~\x03").unwrap();
        reader.resume();
        assert_eq!(next_input(&events), Input::Lost);
        assert_eq!(next_input(&events), ctrl('c'));
        assert!(reader.stop(BOUND));
    }

    #[test]
    fn an_idle_pipe_stays_open_until_eof() {
        let (pipe, mut writer) = std::io::pipe().unwrap();
        rustix::io::ioctl_fionbio(&pipe, true).unwrap();
        let (send, events) = mpsc::channel();
        let reader = Reader::start(pipe.into(), send).unwrap();
        assert_eq!(
            events.recv_timeout(ESC_WAIT * 2),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        writer.write_all(b"\x03").unwrap();
        assert_eq!(next_input(&events), ctrl('c'));
        drop(writer);
        assert_eq!(events.recv_timeout(BOUND), Ok(Event::Closed));
        assert_eq!(
            events.recv_timeout(BOUND),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        assert!(reader.stop(BOUND));
    }

    #[test]
    fn a_terminal_that_goes_closes_the_reader() {
        let mut pty = Pty::open();
        let guard =
            Guard::take_for_test(pty.slave.as_fd(), std::io::sink(), Modes::default()).unwrap();
        let (reader, events) = start_reader(&pty);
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

    // A read that fails but for a hang-up is said once, and the reader ends.
    #[test]
    fn a_read_that_fails_is_said_and_ends_the_reader() {
        let (reading, writing) = std::io::pipe().unwrap();
        drop(reading);
        let (send, events) = mpsc::channel();
        let reader = Reader::start(OwnedFd::from(writing), send).unwrap();
        assert_eq!(
            events.recv_timeout(Duration::from_secs(8)),
            Ok(Event::Failed(Errno::EBADF.desc().to_owned()))
        );
        assert_eq!(
            events.recv_timeout(BOUND),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        assert!(reader.stop(BOUND));
        assert_eq!(events.try_recv(), Err(mpsc::TryRecvError::Disconnected));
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
        let mut pty = Pty::open();
        let original = pty.settings();
        let bound = Duration::from_millis(200);
        let out = Bounded::open(pty.slave.as_fd(), bound).unwrap();
        let mut guard = Guard::take_for_test(pty.slave.as_fd(), out, ALL).unwrap();
        let began = Instant::now();
        guard.out().write_all(&vec![b'x'; 1 << 20]).unwrap();
        let failed = guard.out().flush().unwrap_err();
        assert_eq!(failed.kind(), std::io::ErrorKind::TimedOut);
        assert!(began.elapsed() < bound * 2, "{:?}", began.elapsed());
        // The pty may free a little room meanwhile, so giving back may fit.
        if let Err(why) = guard.release() {
            assert_eq!(why.kind(), std::io::ErrorKind::TimedOut);
        }
        assert!(same_settings(&pty.settings(), &original));

        let deadline = Instant::now() + BOUND;
        let mut seen = pty.read_by(deadline).unwrap();
        guard.release().unwrap();
        let ending = [&[CANCEL][..], GIVEN_BACK].concat();
        while !seen.ends_with(&ending) {
            seen.extend(pty.read_by(deadline).unwrap());
        }
        assert!(seen.len() < 1 << 20, "{}", seen.len());
        drop(guard);
        let late = pty.read_by(Instant::now() + Duration::from_millis(300));
        assert_eq!(late.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_full_pipe_times_out_and_a_hang_up_fails_the_wait() {
        let (reader, writer) = std::io::pipe().unwrap();
        let out = File::from(OwnedFd::from(writer));
        rustix::io::ioctl_fionbio(&out, true).unwrap();
        let mut writer = Bounded {
            out,
            kept: Vec::new(),
            bound: Duration::from_millis(50),
            cut: false,
        };
        writer.write_all(&vec![b'x'; 1 << 22]).unwrap();
        assert_eq!(
            writer.flush().unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
        assert!(writer.cut);
        drop(reader);
        let error = writable_by(&writer.out, Instant::now() + BOUND).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn an_expired_flush_does_not_write_even_when_ready() {
        let mut pty = Pty::open();
        let mut out = Bounded::open(pty.slave.as_fd(), Duration::ZERO).unwrap();
        out.write_all(b"late").unwrap();
        assert_eq!(
            out.flush().unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
        out.bound = BOUND;
        out.write_all(b"new").unwrap();
        out.flush().unwrap();
        assert_eq!(pty.read_by(Instant::now() + BOUND).unwrap(), b"new");
    }

    #[test]
    fn what_is_written_reaches_the_terminal_at_a_flush() {
        let mut pty = Pty::open();
        let mut out = Bounded::open(pty.slave.as_fd(), BOUND).unwrap();
        out.write_all(b"one ").unwrap();
        out.write_all(b"two").unwrap();
        out.flush().unwrap();
        out.flush().unwrap();
        let deadline = Instant::now() + BOUND;
        let mut read = Vec::new();
        while read.len() < 7 {
            read.extend(pty.read_by(deadline).unwrap());
        }
        assert_eq!(read, b"one two");
    }
}
