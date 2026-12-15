//! The terminal the full-screen chat takes, on Unix. `main.rs` supplies the
//! streams, as nothing here reads the environment.
#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the full-screen chat takes these up; until then their tests drive them"
    )
)]

pub(crate) mod events;
pub(crate) mod guard;
pub(crate) mod input;
#[cfg(test)]
mod tests;

use std::io::{self, IsTerminal};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::sync::mpsc::Sender;

use events::{BOUND, Bounded, Event, Reader, Signals};
use guard::{Guard, Modes};

/// The largest size drawn on: a larger one is taken as a misreading.
const MOST_COLUMNS: u16 = 1000;
const MOST_ROWS: u16 = 500;

/// A terminal's size, in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Size {
    pub(crate) columns: u16,
    pub(crate) rows: u16,
}

/// The size of `terminal`, none if unreadable, zero or larger than any
/// screen. ⚠ Never guess one: a wrong size could hide a question.
pub(crate) fn measure(terminal: BorrowedFd<'_>) -> Option<Size> {
    let read = rustix::termios::tcgetwinsize(terminal).ok()?;
    size_from(read.ws_row, read.ws_col)
}

/// The size the terminal gave, if a screen could be that size.
fn size_from(rows: u16, columns: u16) -> Option<Size> {
    let fits = (1..=MOST_ROWS).contains(&rows) && (1..=MOST_COLUMNS).contains(&columns);
    fits.then_some(Size { columns, rows })
}

/// Whether `streams` are all one terminal device. ⚠ Checking each alone lets
/// a question shown on one terminal be answered from another.
pub(crate) fn one_terminal(streams: &[BorrowedFd<'_>]) -> bool {
    let mut device = None;
    for stream in streams {
        if !stream.is_terminal() {
            return false;
        }
        let Ok(found) = stream
            .try_clone_to_owned()
            .map(std::fs::File::from)
            .and_then(|file| file.metadata())
        else {
            return false;
        };
        if !found.file_type().is_char_device() {
            return false;
        }
        match device {
            None => device = Some(found.rdev()),
            Some(seen) if seen != found.rdev() => return false,
            Some(_) => {}
        }
    }
    device.is_some()
}

/// Whether the process's group is the one `terminal` reads for. One behind
/// it, as after `bg`, is stopped by the system if it takes the terminal.
pub(crate) fn in_front(terminal: BorrowedFd<'_>) -> bool {
    nix::unistd::tcgetpgrp(terminal).is_ok_and(|group| group == nix::unistd::getpgrp())
}

/// What `main.rs` found of the process's streams and environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Facts {
    /// Whether standard input, output and error are each a terminal.
    pub(crate) terminals: [bool; 3],
    /// Whether `TERM` allows a terminal to be edited on.
    pub(crate) editable: bool,
}

/// Why the line chat is kept in place of the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kept {
    /// A stream is a file or a pipe.
    Redirected,
    /// `TERM` names a terminal that cannot be edited on.
    Unsuited,
    /// The streams are terminals, but not one terminal.
    Apart,
    /// The process is not in front of its terminal.
    Behind,
    /// The terminal's size cannot be read.
    Unmeasured,
}

/// Whether the screen can be drawn on the terminal `streams` (standard
/// input, output and error) are, and its size there; else why not.
pub(crate) fn screen(facts: Facts, streams: [BorrowedFd<'_>; 3]) -> Result<Size, Kept> {
    if facts.terminals.contains(&false) {
        return Err(Kept::Redirected);
    }
    if !facts.editable {
        return Err(Kept::Unsuited);
    }
    if !one_terminal(&streams) {
        return Err(Kept::Apart);
    }
    let [input, ..] = streams;
    if !in_front(input) {
        return Err(Kept::Behind);
    }
    measure(input).ok_or(Kept::Unmeasured)
}

/// The terminal the screen took, with the thread reading its keys. Dropped,
/// as by a panic, it stops reads before restoring the shell’s settings.
pub(crate) struct Taken {
    guard: Guard<Bounded>,
    /// Taken out once the reader is stopped.
    reader: Option<Reader>,
    terminal: OwnedFd,
}

impl Taken {
    /// Takes `terminal` and sends its input to `events`. `_signals`, started
    /// first, keeps a SIGTERM or SIGHUP from ending the process with it taken.
    pub(crate) fn take(
        terminal: BorrowedFd<'_>,
        modes: Modes,
        events: &Sender<Event>,
        _signals: &Signals,
    ) -> io::Result<Self> {
        if !in_front(terminal) {
            return Err(io::Error::other("the terminal is not in the foreground"));
        }
        Self::start(terminal, modes, events, Guard::take)
    }

    // A detached test PTY has no foreground group.
    #[cfg(test)]
    fn take_for_test(
        terminal: BorrowedFd<'_>,
        modes: Modes,
        events: &Sender<Event>,
        _signals: &Signals,
    ) -> io::Result<Self> {
        Self::start(terminal, modes, events, Guard::take_for_test)
    }

    fn start(
        terminal: BorrowedFd<'_>,
        modes: Modes,
        events: &Sender<Event>,
        take: fn(BorrowedFd<'_>, Bounded, Modes) -> io::Result<Guard<Bounded>>,
    ) -> io::Result<Self> {
        let kept = terminal.try_clone_to_owned()?;
        let read = events::open(terminal, std::fs::OpenOptions::new().read(true))?;
        let out = Bounded::open(terminal, BOUND)?;
        let guard = take(terminal, out, modes)?;
        let reader = Reader::start(read.into(), events.clone())?;
        Ok(Self {
            guard,
            reader: Some(reader),
            terminal: kept,
        })
    }

    /// Where the screen is written.
    pub(crate) const fn out(&mut self) -> &mut Bounded {
        self.guard.out()
    }

    pub(crate) fn size(&self) -> Option<Size> {
        measure(self.terminal.as_fd())
    }

    /// Whether the terminal is taken: it is given back while the process
    /// is stopped, and while it is behind the terminal after a stop.
    pub(crate) const fn taken(&self) -> bool {
        self.guard.taken()
    }

    /// For Ctrl-Z or SIGTSTP: gives the terminal back, stops, and takes it
    /// again if continued in front; whether it did, else [`Taken::resume`].
    pub(crate) fn suspend(&mut self) -> io::Result<bool> {
        // ⚠ Not given back whole, it does not stop: the shell would get it half taken.
        self.give_back()?;
        nix::sys::signal::raise(nix::sys::signal::Signal::SIGSTOP)?;
        self.resume()
    }

    /// Gives the terminal back for a while, its keys no longer read, as
    /// [`Taken::resume`] can take it again.
    pub(crate) fn give_back(&mut self) -> io::Result<()> {
        if let Some(reader) = &self.reader {
            reader.pause();
        }
        self.guard.release()
    }

    /// Takes the terminal again unless another job is in front: whether it
    /// did. Measure and redraw after, as the shell may have drawn over it.
    pub(crate) fn resume(&mut self) -> io::Result<bool> {
        if !in_front(self.terminal.as_fd()) {
            // SIGCONT can also follow a stop imposed without cleanup.
            self.give_back()?;
            return Ok(false);
        }
        let Some(reader) = &self.reader else {
            return Err(io::Error::other("the terminal's reader has stopped"));
        };
        self.guard.reacquire()?;
        reader.resume();
        Ok(true)
    }

    /// Gives the terminal back: the reader stopped within its bound, then
    /// every mode undone and the settings restored.
    pub(crate) fn end(mut self) -> io::Result<()> {
        let stopped = self.reader.take().is_none_or(|reader| reader.stop(BOUND));
        self.guard.release()?;
        if !stopped {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the terminal's reader did not stop",
            ));
        }
        Ok(())
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        // ⚠ A reader not yet paused could start a read once the shell's mode is back.
        if let Some(reader) = &self.reader {
            reader.pause();
        }
    }
}
