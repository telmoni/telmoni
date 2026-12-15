//! The terminal taken from the shell and given back as found, however the
//! program ends: returned, failed partway, or unwound by a panic.

use std::io::{self, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use nix::errno::Errno;
use nix::sys::signal::{SigSet, SigmaskHow, Signal};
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
    in_front: fn(BorrowedFd<'_>) -> bool,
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
        Self::with_foreground(terminal, out, modes, super::in_front)
    }

    // The test runner's PTYs are outside its controlling session.
    #[cfg(test)]
    pub(crate) fn take_for_test(
        terminal: BorrowedFd<'_>,
        out: W,
        modes: Modes,
    ) -> io::Result<Self> {
        Self::with_foreground(terminal, out, modes, |_| true)
    }

    fn with_foreground(
        terminal: BorrowedFd<'_>,
        out: W,
        modes: Modes,
        in_front: fn(BorrowedFd<'_>) -> bool,
    ) -> io::Result<Self> {
        let mut guard = Self {
            terminal: terminal.try_clone_to_owned()?,
            in_front,
            saved: None,
            on: Vec::new(),
            modes,
            out,
        };
        guard.acquire(false)?;
        Ok(guard)
    }

    /// Takes the terminal again after `release`, its settings saved afresh
    /// as the shell may have changed them, and what was typed meanwhile dropped.
    pub(crate) fn reacquire(&mut self) -> io::Result<()> {
        // An extra SIGCONT can arrive with the reader still running.
        if self.taken() {
            return self.require_front();
        }
        let acquired = self.acquire(true);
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
        // A mask failure must not prevent the other cleanup attempts.
        drop(held?);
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

    fn require_front(&self) -> io::Result<()> {
        if !(self.in_front)(self.terminal.as_fd()) {
            return Err(io::Error::other(
                "the process is not in front of the terminal",
            ));
        }
        Ok(())
    }

    fn acquire(&mut self, retaking: bool) -> io::Result<()> {
        // A foreground change can stop both display writes and tcflush.
        let _held = Unstopped::hold()?;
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
        self.require_front()?;
        // Saved first: a change that fails partway is still undone.
        self.saved = Some(saved);
        set(&self.terminal, &raw)?;
        // A mode left on by a failed release is turned on again with the rest.
        self.on.clear();
        for mode in self.modes.listed() {
            // Noted first: a mode half written is still turned off.
            self.on.push(mode);
            self.out.write_all(mode.on())?;
        }
        self.out.flush()?;
        if retaking {
            self.require_front()?;
            termios::tcflush(&self.terminal, FlushArg::TCIFLUSH)?;
        }
        self.require_front()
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
struct Unstopped(SigSet);

impl Unstopped {
    fn hold() -> io::Result<Self> {
        let mut stop = SigSet::empty();
        stop.add(Signal::SIGTTOU);
        Ok(Self(stop.thread_swap_mask(SigmaskHow::SIG_BLOCK)?))
    }
}

impl Drop for Unstopped {
    fn drop(&mut self) {
        let _ = self.0.thread_set_mask();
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

    use super::*;
    use crate::terminal::tests::{Pty, same_settings};

    fn stops_blocked() -> bool {
        SigSet::thread_get_mask().unwrap().contains(Signal::SIGTTOU)
    }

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
            assert!(stops_blocked(), "SIGTTOU must stay blocked through flush");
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
    fn a_terminal_with_no_foreground_of_ours_is_left_alone() {
        let pty = Pty::open();
        let original = pty.settings();
        let out = Failing::default();
        assert!(nix::unistd::tcgetpgrp(&pty.slave).is_err());
        assert!(Guard::take(pty.slave.as_fd(), out.clone(), ALL).is_err());
        assert!(out.written.borrow().is_empty());
        assert!(same_settings(&pty.settings(), &original));
    }

    // Simulate a foreground change just as raw mode starts.
    fn until_raw(terminal: BorrowedFd<'_>) -> bool {
        assert!(stops_blocked());
        termios::tcgetattr(terminal)
            .unwrap()
            .local_flags
            .contains(termios::LocalFlags::ICANON)
    }

    #[test]
    fn losing_the_foreground_while_taking_or_retaking_undoes_the_modes() {
        let pty = Pty::open();
        let original = pty.settings();
        let before = stops_blocked();
        let out = Failing::default();
        assert!(Guard::with_foreground(pty.slave.as_fd(), out.clone(), ALL, until_raw).is_err());
        assert!(same_settings(&pty.settings(), &original));
        assert_eq!(stops_blocked(), before);
        assert_eq!(*out.written.borrow(), [TAKEN, GIVEN_BACK].concat());

        let mut guard = Guard::take_for_test(pty.slave.as_fd(), out.clone(), ALL).unwrap();
        guard.release().unwrap();
        guard.in_front = until_raw;
        assert!(guard.reacquire().is_err());
        assert!(!guard.taken());
        assert!(same_settings(&pty.settings(), &original));
        assert_eq!(stops_blocked(), before);
        assert_eq!(
            *out.written.borrow(),
            [TAKEN, GIVEN_BACK].concat().repeat(3)
        );
    }

    #[test]
    fn a_terminal_taken_and_given_back_is_as_it_was() {
        let pty = Pty::open();
        let original = pty.settings();
        let out = Failing::default();
        let mut guard = Guard::take_for_test(pty.slave.as_fd(), out.clone(), ALL).unwrap();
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
            assert!(Guard::take_for_test(pty.slave.as_fd(), out.clone(), ALL).is_err());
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
            let mut guard = Guard::take_for_test(pty.slave.as_fd(), out.clone(), ALL).unwrap();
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

    // The first ten steps take and give back the terminal before retaking it.
    #[test]
    fn a_failure_while_retaking_gives_the_terminal_back() {
        for step in 0..5 {
            let pty = Pty::open();
            let original = pty.settings();
            let out = Failing {
                fails: Some(10 + step),
                ..Failing::default()
            };
            let mut guard = Guard::take_for_test(pty.slave.as_fd(), out.clone(), ALL).unwrap();
            guard.release().unwrap();
            assert_eq!(guard.reacquire().unwrap_err().to_string(), "injected");
            assert!(!guard.taken());
            assert!(same_settings(&pty.settings(), &original));
            let mut expected = [TAKEN, GIVEN_BACK].concat();
            let begun = &MODES[..(step + 1).min(4)];
            expected.extend(sequences(begun, true, (step < 4).then_some(step)));
            expected.extend(sequences(begun, false, None));
            assert_eq!(*out.written.borrow(), expected, "retaking at {step}");
        }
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
        drop(Guard::take_for_test(pty.slave.as_fd(), Trickle(Rc::clone(&written)), ALL).unwrap());
        assert_eq!(*written.borrow(), [TAKEN, GIVEN_BACK].concat());
    }

    // What is typed while the terminal is given back is not read as an answer after.
    #[test]
    fn what_was_typed_while_given_back_is_dropped_on_retaking() {
        let mut pty = Pty::open();
        let mut guard =
            Guard::take_for_test(pty.slave.as_fd(), io::sink(), Modes::default()).unwrap();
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
        drop(Guard::take_for_test(pty.slave.as_fd(), out.clone(), Modes::default()).unwrap());
        assert!(out.written.borrow().is_empty());
        assert!(same_settings(&pty.settings(), &original));
    }
}
