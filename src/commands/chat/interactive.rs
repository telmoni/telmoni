//! The terminal end of the interactive chat. Keep signal handling and
//! process cleanup with the line chat. Only a real terminal changes mode.

use std::io::{self, IsTerminal, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use telmoni::acp::Process;
use telmoni::chat::{Event, Interactive, Key, Place, run_interactive};

pub(super) fn supported() -> bool {
    cfg!(unix)
        && io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && io::stderr().is_terminal()
        && std::env::var("TERM").is_ok_and(|term| !matches!(term.as_str(), "" | "dumb" | "unknown"))
        && size().is_some_and(|(columns, rows)| columns > 0 && rows > 0)
}

/// Asks `stty` of the terminal: the system's own calls are `unsafe` here.
fn stty(args: &[&str]) -> Result<String> {
    let output = Command::new("/bin/stty")
        .args(args)
        .stdin(Stdio::inherit())
        .output()
        .context("could not reach the terminal")?;
    if !output.status.success() {
        bail!("could not set or read the terminal mode");
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// How many columns and rows the terminal typed at has, where it says.
pub(super) fn size() -> Option<(usize, usize)> {
    let size = stty(&["size"]).ok()?;
    let mut fields = size.split_whitespace();
    let rows = fields.next()?.parse().ok()?;
    let columns = fields.next()?.parse().ok()?;
    Some((columns, rows))
}

struct Restore(String);

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = stty(&[&self.0]);
        let _ = io::stderr().write_all(b"\x1b[0m\x1b[?25h\x1b[?1049l");
    }
}

pub(super) fn hold(
    first: Process,
    events: &Receiver<Event>,
    sender: &Sender<Event>,
    place: Place<'_>,
    colour: bool,
) -> Result<()> {
    let _restore = Restore(stty(&["-g"])?);
    // Keep ISIG, so Ctrl-C still reaches the chat even during a large draw.
    // Time out after a tenth of a second to redraw while nobody is typing.
    stty(&[
        "-icanon", "-echo", "-iexten", "-ixon", "isig", "min", "0", "time", "1",
    ])?;
    io::stderr().write_all(b"\x1b[?1049h")?;
    let display = Interactive::new(super::SETTLE).with_painter(move |rows| draw(rows, colour));
    std::thread::scope(|scope| {
        let (finished, end) = std::sync::mpsc::channel::<()>();
        let terminal = scope.spawn(|| {
            let result = interact(&display, sender, end);
            if result.is_err() {
                for event in [Event::Interrupt, Event::Interrupt, Event::InputClosed] {
                    let _ = sender.send(event);
                }
            }
            result
        });
        let result = run_interactive(first, events, place, &display, &mut |_, _| {});
        drop(finished);
        terminal.join().expect("terminal input")?;
        result
    })
}

fn interact(display: &Interactive, sender: &Sender<Event>, end: Receiver<()>) -> Result<()> {
    let mut keys = Keys::default();
    let mut input = io::stdin().lock();
    let mut bytes = [0; 1024];
    let mut dimensions = None;
    let mut resize = Instant::now();
    let mut closed = false;
    loop {
        let done = matches!(
            end.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        );
        if Instant::now() >= resize {
            dimensions = size();
            resize = Instant::now() + Duration::from_millis(500);
        }
        let (width, height) = dimensions.context("terminal disconnected")?;
        display.paint(width, height)?;
        if done {
            return Ok(());
        }
        if closed {
            // Ctrl-D ends input, but a turn already sent can still reply.
            let _ = end.recv_timeout(Duration::from_millis(100));
            continue;
        }
        let n = input.read(&mut bytes)?;
        let at = Instant::now();
        for &byte in &bytes[..n] {
            if byte == 4 {
                let _ = sender.send(Event::InputClosed);
                closed = true;
                break;
            }
            if let Some(key) = keys.take(byte)
                && let Some(event) = display.key(key, at)
                && sender.send(event).is_err()
            {
                return Ok(());
            }
        }
    }
}

fn draw(rows: &[String], colour: bool) -> io::Result<()> {
    let mut frame = String::from("\x1b[?25l\x1b[H");
    for (i, line) in rows.iter().enumerate() {
        if i != 0 {
            frame.push_str("\r\n");
        }
        frame.push_str("\x1b[2K");
        let tone = if !colour {
            ""
        } else if i == 0 {
            "\x1b[1;36m"
        } else if i == 1 || i + 2 == rows.len() {
            "\x1b[2m"
        } else if i + 1 == rows.len() {
            "\x1b[1m"
        } else {
            ""
        };
        frame.push_str(tone);
        frame.push_str(line);
        if !tone.is_empty() {
            frame.push_str("\x1b[0m");
        }
    }
    frame.push_str("\x1b[J\x1b[?25h");
    io::stderr().write_all(frame.as_bytes())
}

/// A character or a terminal key may straddle reads.
#[derive(Default)]
struct Keys {
    sequence: Vec<u8>,
    character: Vec<u8>,
}

impl Keys {
    fn take(&mut self, byte: u8) -> Option<Key> {
        if byte == 27 {
            self.character.clear();
            self.sequence = vec![27];
            return None;
        }
        if !self.sequence.is_empty() {
            self.sequence.push(byte);
            if self.sequence.len() == 2 && matches!(byte, b'[' | b'O') {
                return None;
            }
            if self.sequence.len() < 32 && (32..64).contains(&byte) {
                return None;
            }
            let key = match self.sequence.as_slice() {
                b"\x1b[5~" => Some(Key::PageUp),
                b"\x1b[6~" => Some(Key::PageDown),
                _ => None,
            };
            self.sequence.clear();
            return key;
        }
        if byte.is_ascii() {
            self.character.clear();
        }
        match byte {
            b'\r' | b'\n' => Some(Key::Enter),
            8 | 127 => Some(Key::Backspace),
            21 => Some(Key::Clear),
            b'\t' => Some(Key::Next),
            0..=31 => None,
            _ => {
                self.character.push(byte);
                let c = match std::str::from_utf8(&self.character) {
                    Ok(text) => text.chars().next(),
                    Err(error) if error.error_len().is_none() => return None,
                    Err(_) => Some(char::REPLACEMENT_CHARACTER),
                };
                self.character.clear();
                c.map(Key::Text)
            }
        }
    }
}
