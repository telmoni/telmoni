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

/// Whether another process group is in front of `terminal`, the process's own.
fn behind(terminal: BorrowedFd<'_>) -> bool {
    nix::unistd::tcgetpgrp(terminal).is_ok_and(|group| group != nix::unistd::getpgrp())
}

fn timed_out(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, what)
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
/// as by a panic, it is given back once the reader has paused, a read at most.
pub(crate) struct Taken {
    // ⚠ First, so it is given back before the paused reader is told to stop.
    guard: Guard<Bounded>,
    /// None once it failed to pause in time and was told to stop.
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
        if behind(terminal) {
            return Err(io::Error::other("another job is in front of the terminal"));
        }
        // All that can fail without the terminal comes before it is changed.
        let (read, kept) = (
            terminal.try_clone_to_owned()?,
            terminal.try_clone_to_owned()?,
        );
        let out = Bounded::open(terminal, BOUND)?;
        let guard = Guard::take(terminal, out, modes)?;
        let reader = Reader::start(read, events.clone())?;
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
        let paused = self
            .reader
            .as_ref()
            .is_none_or(|reader| reader.pause(BOUND));
        if !paused {
            // Dropped, it is told to stop: it must not read the shell's lines.
            self.reader = None;
        }
        let released = self.guard.release();
        if !paused {
            return Err(timed_out("the terminal's reader did not pause"));
        }
        released
    }

    /// Takes the terminal again unless another job is in front: whether it
    /// did. Measure and redraw after, as the shell may have drawn over it.
    pub(crate) fn resume(&mut self) -> io::Result<bool> {
        if behind(self.terminal.as_fd()) {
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
            return Err(timed_out("the terminal's reader did not stop"));
        }
        Ok(())
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        // ⚠ A reader not yet paused could start a read once the shell's mode is back.
        if let Some(reader) = &self.reader {
            reader.pause(BOUND);
        }
    }
}
