//! The terminal taken from the shell and given back as found, however the
//! program ends: returned, failed partway, or unwound by a panic.

use std::io::{self, Write};
use std::os::fd::{BorrowedFd, OwnedFd};

use nix::errno::Errno;
use nix::sys::signal::{SigSet, SigmaskHow, Signal, pthread_sigmask};
use nix::sys::termios::{self, FlushArg, SetArg, SpecialCharacterIndices, Termios};

/// How long a read of the terminal waits for a key, in tenths of a second:
/// a reader looks for shutdown and deadlines between reads.
const KEY_WAIT: u8 = 1;

/// What of the terminal the screen takes, besides its keys.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Modes {
    pub(crate) alternate_screen: bool,
    pub(crate) hidden_cursor: bool,
    pub(crate) paste: bool,
    pub(crate) mouse: bool,
}

/// One mode the guard turns on, and back off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    AlternateScreen,
    HiddenCursor,
    Paste,
    Mouse,
}

impl Mode {
    const fn on(self) -> &'static [u8] {
        match self {
            Self::AlternateScreen => b"\x1b[?1049h",
            Self::HiddenCursor => b"\x1b[?25l",
            Self::Paste => b"\x1b[?2004h",
            Self::Mouse => b"\x1b[?1000h\x1b[?1006h",
        }
    }

    /// ⚠ A terminal cannot say which were on before, so each is given back
    /// as terminals start: main screen, cursor shown, no paste or mouse.
    const fn off(self) -> &'static [u8] {
        match self {
            Self::AlternateScreen => b"\x1b[?1049l",
            Self::HiddenCursor => b"\x1b[?25h",
            Self::Paste => b"\x1b[?2004l",
            Self::Mouse => b"\x1b[?1006l\x1b[?1000l",
        }
    }
}

impl Modes {
    /// The modes asked for, in the order they are turned on.
    fn listed(self) -> Vec<Mode> {
        [
            (self.alternate_screen, Mode::AlternateScreen),
            (self.hidden_cursor, Mode::HiddenCursor),
            (self.paste, Mode::Paste),
            (self.mouse, Mode::Mouse),
        ]
        .into_iter()
        .filter_map(|(wanted, mode)| wanted.then_some(mode))
        .collect()
    }
}

/// The terminal taken: raw input with a timed read, and the modes asked for
/// written to `out`. Dropped, it gives the terminal back.
pub(crate) struct Guard<W: Write> {
    terminal: OwnedFd,
    /// The settings found, kept until they are restored.
    saved: Option<Termios>,
    /// The modes turned on, or being turned on, kept until all are off.
    on: Vec<Mode>,
    modes: Modes,
    out: W,
}

impl<W: Write> Guard<W> {
    /// Takes `terminal`, writing its modes to `out`. A step that fails
    /// gives back what the steps before it took.
    pub(crate) fn take(terminal: BorrowedFd<'_>, out: W, modes: Modes) -> io::Result<Self> {
        let mut guard = Self {
            terminal: terminal.try_clone_to_owned()?,
            saved: None,
            on: Vec::new(),
            modes,
            out,
        };
        guard.acquire()?;
        Ok(guard)
    }

    /// Takes the terminal again after `release`, its settings saved afresh
    /// as the shell may have changed them, and what was typed meanwhile dropped.
    pub(crate) fn reacquire(&mut self) -> io::Result<()> {
        if self.taken() {
            return Ok(());
        }
        let acquired = self
            .acquire()
            .and_then(|()| Ok(termios::tcflush(&self.terminal, FlushArg::TCIFLUSH)?));
        if acquired.is_err() {
            let _ = self.release();
        }
        acquired
    }

    /// Gives the terminal back, for `reacquire` to take again. Each step is
    /// tried; what fails is kept, for the next call or the drop to try again.
    pub(crate) fn release(&mut self) -> io::Result<()> {
        // ⚠ Behind the terminal, giving it back would stop the process half done.
        let held = Unstopped::hold();
        let mut first = None;
        if !self.on.is_empty() {
            let mut off = None;
            for mode in self.on.iter().rev() {
                note(&mut off, self.out.write_all(mode.off()));
            }
            note(&mut off, self.out.flush());
            match off {
                None => self.on.clear(),
                failed => first = failed,
            }
        }
        if let Some(saved) = &self.saved {
            match set(&self.terminal, saved) {
                Ok(()) => self.saved = None,
                Err(why) => note(&mut first, Err(why)),
            }
        }
        drop(held);
        first.map_or(Ok(()), Err)
    }

    /// Whether the terminal is taken.
    pub(crate) const fn taken(&self) -> bool {
        self.saved.is_some()
    }

    /// Where the screen is written.
    pub(crate) const fn out(&mut self) -> &mut W {
        &mut self.out
    }

    fn acquire(&mut self) -> io::Result<()> {
        let saved = termios::tcgetattr(&self.terminal)?;
        let mut raw = saved.clone();
        termios::cfmakeraw(&mut raw);
        let chars = &mut raw.control_chars;
        // A read waits for no key, and at most a while for one.
        if let Some(least) = chars.get_mut(SpecialCharacterIndices::VMIN as usize) {
            *least = 0;
        }
        if let Some(wait) = chars.get_mut(SpecialCharacterIndices::VTIME as usize) {
            *wait = KEY_WAIT;
        }
        // ⚠ Checked with SIGTTOU held, so a job put in front just now is not stopped.
        let held = Unstopped::hold();
        let group = nix::unistd::tcgetpgrp(&self.terminal);
        if group.is_ok_and(|group| group != nix::unistd::getpgrp()) {
            return Err(io::Error::other("another job is in front of the terminal"));
        }
        // Saved first: a change that fails partway is still undone.
        self.saved = Some(saved);
        set(&self.terminal, &raw)?;
        drop(held);
        // A mode left on by a failed release is turned on again with the rest.
        self.on.clear();
        for mode in self.modes.listed() {
            // Noted first: a mode half written is still turned off.
            self.on.push(mode);
            self.out.write_all(mode.on())?;
        }
        self.out.flush()
    }
}

impl<W: Write> Drop for Guard<W> {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

/// Sets `terminal`'s settings at once: waiting for output to drain could
/// wait for ever on a terminal that has stopped taking it.
fn set(terminal: &OwnedFd, settings: &Termios) -> io::Result<()> {
    loop {
        match termios::tcsetattr(terminal, SetArg::TCSANOW, settings) {
            Err(Errno::EINTR) => {}
            done => return Ok(done?),
        }
    }
}

/// SIGTTOU held off this thread, and let through again when dropped.
struct Unstopped(Option<SigSet>);

impl Unstopped {
    fn hold() -> Self {
        let mut stop = SigSet::empty();
        stop.add(Signal::SIGTTOU);
        let mut before = SigSet::empty();
        let held = pthread_sigmask(SigmaskHow::SIG_BLOCK, Some(&stop), Some(&mut before));
        Self(held.is_ok().then_some(before))
    }
}

impl Drop for Unstopped {
    fn drop(&mut self) {
        if let Some(before) = self.0.take() {
            let _ = pthread_sigmask(SigmaskHow::SIG_SETMASK, Some(&before), None);
        }
    }
}

/// Keeps the first failure, so each later step of giving back is still tried.
fn note(first: &mut Option<io::Error>, result: io::Result<()>) {
    if let Err(why) = result {
        first.get_or_insert(why);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use std::os::fd::AsFd;

    use super::*;
    use crate::terminal::tests::{Pty, same_settings};

    /// A writer that fails at its `fails`th write or flush, counting from
    /// zero, and keeps what it was given.
    #[derive(Clone, Default)]
    struct Failing {
        written: Rc<RefCell<Vec<u8>>>,
        steps: Rc<RefCell<usize>>,
        fails: Option<usize>,
    }

    impl Failing {
        fn step(&self) -> io::Result<()> {
            let mut steps = self.steps.borrow_mut();
            let this = *steps;
            *steps += 1;
            if self.fails == Some(this) {
                return Err(io::Error::other("injected"));
            }
            Ok(())
        }
    }

    impl Write for Failing {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.step()?;
            self.written.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            self.step()
        }
    }

    const ALL: Modes = Modes {
        alternate_screen: true,
        hidden_cursor: true,
        paste: true,
        mouse: true,
    };

    const TAKEN: &[u8] = b"\x1b[?1049h\x1b[?25l\x1b[?2004h\x1b[?1000h\x1b[?1006h";
    const GIVEN_BACK: &[u8] = b"\x1b[?1006l\x1b[?1000l\x1b[?2004l\x1b[?25h\x1b[?1049l";

    #[test]
    fn a_terminal_taken_and_given_back_is_as_it_was() {
        let pty = Pty::open();
        let original = pty.settings();
        let out = Failing::default();
        let mut guard = Guard::take(pty.slave.as_fd(), out.clone(), ALL).unwrap();
        assert!(guard.taken());
        let raw = pty.settings();
        assert!(!same_settings(&raw, &original));
        assert_eq!(raw.control_chars[SpecialCharacterIndices::VMIN as usize], 0);
        assert_eq!(out.written.borrow().as_slice(), TAKEN);

        guard.release().unwrap();
        assert!(!guard.taken());
        assert!(same_settings(&pty.settings(), &original));
        guard.release().unwrap();
        guard.reacquire().unwrap();
        assert!(guard.taken());
        drop(guard);
        assert!(same_settings(&pty.settings(), &original));
        let expected = [TAKEN, GIVEN_BACK, TAKEN, GIVEN_BACK].concat();
        assert_eq!(*out.written.borrow(), expected);
    }

    const MODES: [Mode; 4] = [
        Mode::AlternateScreen,
        Mode::HiddenCursor,
        Mode::Paste,
        Mode::Mouse,
    ];

    /// What turning `modes` on writes, or off, but for the write `failed`.
    fn sequences(modes: &[Mode], on: bool, failed: Option<usize>) -> Vec<u8> {
        let each = modes
            .iter()
            .map(|mode| if on { mode.on() } else { mode.off() });
        let ordered: Vec<_> = if on {
            each.collect()
        } else {
            each.rev().collect()
        };
        let kept = ordered
            .iter()
            .enumerate()
            .filter(|(at, _)| Some(*at) != failed);
        kept.flat_map(|(_, bytes)| bytes.iter().copied()).collect()
    }

    // Taking fails at each write and flush in turn, and every mode maybe on is undone.
    #[test]
    fn a_failure_while_taking_gives_back_what_was_taken() {
        // Four modes written, then a flush.
        for fails in 0..5 {
            let pty = Pty::open();
            let original = pty.settings();
            let out = Failing {
                fails: Some(fails),
                ..Failing::default()
            };
            assert!(Guard::take(pty.slave.as_fd(), out.clone(), ALL).is_err());
            assert!(
                same_settings(&pty.settings(), &original),
                "failing at {fails}"
            );
            // The mode whose write failed may be half on, so it is turned off too.
            let begun = &MODES[..(fails + 1).min(4)];
            let mut expected = sequences(begun, true, (fails < 4).then_some(fails));
            expected.extend(sequences(begun, false, None));
            assert_eq!(*out.written.borrow(), expected, "failing at {fails}");
        }
    }

    // Giving back fails at each write and flush in turn: the rest is done, then all of it again.
    #[test]
    fn a_failure_while_giving_back_tries_every_step_and_is_retried() {
        // Five steps take the terminal; four writes and a flush give it back.
        for fails in 5..10 {
            let pty = Pty::open();
            let original = pty.settings();
            let out = Failing {
                fails: Some(fails),
                ..Failing::default()
            };
            let mut guard = Guard::take(pty.slave.as_fd(), out.clone(), ALL).unwrap();
            let failed = guard.release().unwrap_err();
            assert_eq!(failed.to_string(), "injected");
            assert!(same_settings(&pty.settings(), &original));
            assert!(!guard.taken());
            let mut expected = TAKEN.to_vec();
            expected.extend(sequences(&MODES, false, (fails < 9).then_some(fails - 5)));
            assert_eq!(*out.written.borrow(), expected, "failing at {fails}");

            guard.release().unwrap();
            expected.extend_from_slice(GIVEN_BACK);
            assert_eq!(*out.written.borrow(), expected, "retried after {fails}");
            guard.release().unwrap();
            drop(guard);
            assert_eq!(*out.written.borrow(), expected, "done after {fails}");
        }
    }

    // Retaking fails at its second write: the terminal is given back again.
    #[test]
    fn a_failure_while_retaking_gives_the_terminal_back() {
        let pty = Pty::open();
        let original = pty.settings();
        let out = Failing {
            fails: Some(11),
            ..Failing::default()
        };
        let mut guard = Guard::take(pty.slave.as_fd(), out.clone(), ALL).unwrap();
        guard.release().unwrap();
        assert!(guard.reacquire().is_err());
        assert!(!guard.taken());
        assert!(same_settings(&pty.settings(), &original));
        let mut expected = [TAKEN, GIVEN_BACK].concat();
        expected.extend(sequences(&MODES[..2], true, Some(1)));
        expected.extend(sequences(&MODES[..2], false, None));
        assert_eq!(*out.written.borrow(), expected);
    }

    /// A writer that takes a byte at a time.
    struct Trickle(Rc<RefCell<Vec<u8>>>);

    impl Write for Trickle {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend(bytes.first());
            Ok(bytes.len().min(1))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_writer_that_takes_part_of_a_write_is_given_the_rest() {
        let pty = Pty::open();
        let written = Rc::new(RefCell::new(Vec::new()));
        drop(Guard::take(pty.slave.as_fd(), Trickle(Rc::clone(&written)), ALL).unwrap());
        assert_eq!(*written.borrow(), [TAKEN, GIVEN_BACK].concat());
    }

    // What is typed while the terminal is given back is not read as an answer after.
    #[test]
    fn what_was_typed_while_given_back_is_dropped_on_retaking() {
        let mut pty = Pty::open();
        let mut guard = Guard::take(pty.slave.as_fd(), io::sink(), Modes::default()).unwrap();
        guard.release().unwrap();
        pty.master.write_all(b"yes\r").unwrap();
        guard.reacquire().unwrap();
        let mut read = [0_u8; 8];
        assert_eq!(nix::unistd::read(pty.slave.as_fd(), &mut read), Ok(0));
    }

    #[test]
    fn no_mode_asked_for_writes_nothing() {
        let pty = Pty::open();
        let original = pty.settings();
        let out = Failing::default();
        drop(Guard::take(pty.slave.as_fd(), out.clone(), Modes::default()).unwrap());
        assert!(out.written.borrow().is_empty());
        assert!(same_settings(&pty.settings(), &original));
    }
}
