//! The terminal under the screen: its mode, its size, the keys read from it and
//! the rows drawn on it. Signals are heard where the program starts a chat, which
//! tells of them here.

use std::io::{self, IsTerminal, Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use super::keys::Keys;
use super::{Interactive, Key, Row};
use crate::acp::Process;
use crate::chat::{Event, Place, run_interactive};

/// How long a frame stands before the next: what comes meanwhile is in that.
const FRAME: Duration = Duration::from_millis(16);

/// How often the terminal is asked for its size where nothing says that it
/// changed: not every system tells a program that waits to hear it.
const ASKED: Duration = Duration::from_secs(2);

/// How soon a read returns that finds nothing typed, in tenths of a second.
const TYPED: &str = "1";

pub fn supported() -> bool {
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
pub fn size() -> Option<(usize, usize)> {
    let size = stty(&["size"]).ok()?;
    let mut fields = size.split_whitespace();
    let rows = fields.next()?.parse().ok()?;
    let columns = fields.next()?.parse().ok()?;
    Some((columns, rows))
}

/// How the terminal was set before the screen took it, for as long as it has
/// it. Held while it is drawn on or given back, so that nothing is drawn on a
/// terminal that was given back, and nobody leaves before it is.
static BEFORE: Mutex<Option<Terminal>> = Mutex::new(None);

struct Terminal {
    settings: String,
    output: Option<std::fs::File>,
    over: Arc<AtomicBool>,
}

impl Terminal {
    fn new(over: &Arc<AtomicBool>) -> Result<Self> {
        // On Linux we can reopen stderr independently. Changing its flags in
        // place could also make the shell's input nonblocking.
        #[cfg(target_os = "linux")]
        let output = {
            use nix::fcntl::OFlag;
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::File::options()
                .write(true)
                .custom_flags((OFlag::O_NONBLOCK | OFlag::O_NOCTTY).bits())
                .open("/proc/self/fd/2")
                .ok()
        };
        #[cfg(not(target_os = "linux"))]
        let output = None;
        Ok(Self {
            settings: stty(&["-g"])?,
            output,
            over: Arc::clone(over),
        })
    }

    /// A terminal which stopped taking output must not hold the chat open
    /// after the person has asked to leave.
    fn write(&self, mut bytes: &[u8]) -> io::Result<()> {
        let Some(mut out) = self.output.as_ref() else {
            return io::stderr().write_all(bytes);
        };
        let mut stalled = None;
        while !bytes.is_empty() {
            match out.write(bytes) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    bytes = &bytes[n..];
                    stalled = None;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    // Give even the final frame a chance to drain. ⚠ Until the
                    // chat is over there is no limit: a connection that hangs
                    // for a while must not end a turn.
                    let elapsed = stalled.get_or_insert_with(Instant::now).elapsed();
                    if self.over.load(Ordering::Acquire) && elapsed >= Duration::from_millis(250) {
                        return Ok(());
                    }
                    std::thread::sleep(FRAME);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

fn before() -> MutexGuard<'static, Option<Terminal>> {
    BEFORE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn restore() {
    let mut before = before();
    if let Some(terminal) = before.take() {
        terminal.over.store(true, Ordering::Release);
        let _ = stty(&[&terminal.settings]);
        let _ = terminal.write(b"\x1b[0m\x1b[?25h\x1b[?1049l");
    }
}

/// Has the terminal pass on each key as it is pressed, and show none itself. ⚠
/// One that was given back is left alone.
fn take() -> Result<()> {
    let before = before();
    if before.is_some() {
        // Keep ISIG, so Ctrl-C still reaches the chat even during a large draw.
        stty(&[
            "-icanon", "-echo", "-iexten", "-ixon", "isig", "min", "0", "time", TYPED,
        ])?;
    }
    Ok(())
}

/// Gives the terminal back where the program ends without leaving [`hold`].
/// ⚠ One that takes nothing more is not waited for.
#[cfg(unix)]
pub fn give_back() {
    let (given, back) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        restore();
        let _ = given.send(());
    });
    let _ = back.recv_timeout(Duration::from_secs(2));
}

struct Restore;

impl Drop for Restore {
    fn drop(&mut self) {
        restore();
    }
}

pub fn hold(
    first: Process,
    events: &Receiver<Event>,
    sender: &Sender<Event>,
    place: Place<'_>,
    colour: bool,
    settle: Duration,
) -> Result<()> {
    let over = Arc::new(AtomicBool::new(false));
    *before() = Some(Terminal::new(&over)?);
    let _restore = Restore;
    take()?;
    // No setting says how wide it draws what is narrow in most and wide in some:
    // it is asked where the cursor is behind one. ⚠ In the second row: what it
    // answers of the first is what some keys send.
    if let Some(terminal) = before().as_ref() {
        terminal.write("\x1b[?1049h\x1b[2;1H·\x1b[6n".as_bytes())?;
    }
    let mut drawn = Vec::new();
    let mut display = Interactive::new(settle);
    display.clipboard = Some(copy);
    let display = display.with_painter(move |rows| draw(&mut drawn, rows, colour));
    WHOLE.store(true, Ordering::Relaxed);
    let (width, height) = size().context("terminal disconnected")?;
    // ⚠ Before any key is read: it takes none while it has no size.
    display.paint(width, height)?;
    let room = Mutex::new((width, height));
    // What fails ends the chat as from the keys.
    let or_end = |result: Result<()>| {
        if result.is_err() {
            let _ = sender.send(Event::Gone);
        }
        result
    };
    std::thread::scope(|scope| {
        let ends = Ends(&over, &display);
        let drawing = scope.spawn(|| or_end(keep_drawn(&display, &room, &over)));
        let typing = scope.spawn(|| or_end(read_keys(&display, sender, &over)));
        let sizing = scope.spawn(|| or_end(keep_size(&display, &room, &over)));
        let result = run_interactive(first, events, place, &display, &mut |_, _| {});
        drop(ends);
        for thread in [drawing, typing, sizing] {
            thread.join().expect("terminal")?;
        }
        result
    })
}

/// Has the threads at the terminal end as the chat does, however that is.
struct Ends<'a>(&'a AtomicBool, &'a Interactive);

impl Drop for Ends<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
        self.1.wake();
        resized();
    }
}

/// Whether the terminal may have another size, or not show what was drawn.
static RESIZED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Whether the program was stopped, as by Ctrl-Z, and goes on. ⚠ The shell has
/// set the terminal its own way since.
static CONTINUED: AtomicBool = AtomicBool::new(false);

/// Whether the next frame is drawn whole, whatever the last one had.
static WHOLE: AtomicBool = AtomicBool::new(false);

/// The program goes on after it was stopped.
#[cfg(unix)]
pub fn continued() {
    CONTINUED.store(true, Ordering::Release);
    resized();
}

/// The terminal has another size.
pub fn resized() {
    *RESIZED.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
    RESIZED.1.notify_all();
}

/// Draws each change as it comes, until the chat is `over`.
fn keep_drawn(
    display: &Interactive,
    room: &Mutex<(usize, usize)>,
    over: &AtomicBool,
) -> Result<()> {
    loop {
        let last = over.load(Ordering::Acquire);
        let (width, height) = *room.lock().expect("terminal size");
        display.paint(width, height)?;
        if last {
            return Ok(());
        }
        std::thread::sleep(FRAME);
        // The paint may have consumed the wake-up from Ends::drop.
        if !over.load(Ordering::Acquire) {
            display.changed();
        }
    }
}

/// Keeps `room` as the terminal has it, until the chat is `over`.
fn keep_size(display: &Interactive, room: &Mutex<(usize, usize)>, over: &AtomicBool) -> Result<()> {
    loop {
        let told = RESIZED.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut told, _) = RESIZED
            .1
            .wait_timeout_while(told, ASKED, |told| !*told)
            .unwrap_or_else(PoisonError::into_inner);
        let told = std::mem::take(&mut *told);
        if over.load(Ordering::Acquire) {
            return Ok(());
        }
        if CONTINUED.swap(false, Ordering::Acquire) {
            take()?;
        }
        let now = size().context("terminal disconnected")?;
        let before = std::mem::replace(&mut *room.lock().expect("terminal size"), now);
        if told || before != now {
            WHOLE.store(true, Ordering::Relaxed);
            display.wake();
        }
    }
}

/// Passes on what is typed, until that ends or the chat is `over`.
fn read_keys(display: &Interactive, sender: &Sender<Event>, over: &AtomicBool) -> Result<()> {
    let mut keys = Keys::default();
    let mut input = io::stdin().lock();
    let mut bytes = [0; 1024];
    while !over.load(Ordering::Acquire) {
        let since = Instant::now();
        let n = input.read(&mut bytes)?;
        let at = Instant::now();
        if n == 0 {
            if keys.quiet() {
                display.key(Key::Other, at);
            }
            // ⚠ From a terminal that is gone it returns at once.
            if at - since < Duration::from_millis(50) {
                size().context("terminal disconnected")?;
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        for &byte in &bytes[..n] {
            match byte {
                // Ctrl-D ends input, but a turn already sent can still reply.
                4 => {
                    let _ = sender.send(Event::InputClosed);
                    return Ok(());
                }
                // Ctrl-L, for what something else wrote over the screen.
                12 => {
                    WHOLE.store(true, Ordering::Relaxed);
                }
                _ => {}
            }
            if let Some(key) = keys.take(byte)
                && let Some(event) = display.key(key, at)
                && sender.send(event).is_err()
            {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// OSC 52 uses standard padded Base64. Never ask for clipboard contents.
fn clipboard_request(text: &str) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut request = String::from("\x1b]52;c;");
    for chunk in text.as_bytes().chunks(3) {
        let mut bytes = [0; 4];
        bytes[1..=chunk.len()].copy_from_slice(chunk);
        let bits = u32::from_be_bytes(bytes);
        for i in 0..4 {
            let index = (bits >> (18 - 6 * i)) & 63;
            request.push(if i <= chunk.len() {
                char::from(LETTERS[index as usize])
            } else {
                '='
            });
        }
    }
    request.push_str("\x1b\\");
    request
}

fn copy(text: &str) -> io::Result<()> {
    let request = clipboard_request(text);
    let before = before();
    let Some(terminal) = before.as_ref() else {
        return Err(io::Error::other("terminal returned"));
    };
    terminal.write(request.as_bytes())
}

#[test]
fn the_clipboard_uses_standard_padded_base64() {
    for (text, encoded) in [("😀", "8J+YgA=="), ("ab", "YWI="), ("ab~ab?", "YWJ+YWI/")] {
        assert_eq!(
            clipboard_request(text),
            format!("\x1b]52;c;{encoded}\x1b\\")
        );
    }
}

/// Draws those of `rows` that are not as `drawn` has them from the last time, in
/// one go where the terminal can, so that no part of a frame is seen on its own.
fn draw(drawn: &mut Vec<String>, rows: &[Row], colour: bool) -> io::Result<()> {
    let before = before();
    let Some(terminal) = before.as_ref() else {
        return Ok(());
    };
    let now: Vec<String> = rows.iter().map(|row| row.drawn(colour)).collect();
    let whole = WHOLE.swap(false, Ordering::Relaxed) || drawn.len() != now.len();
    let Some(frame) = frame(drawn, &now, whole, rows.iter().any(Row::is_typed)) else {
        return Ok(());
    };
    *drawn = now;
    terminal.write(frame.as_bytes())
}

/// What makes of the rows `before` those of `now`, all of them where it is drawn
/// `whole`. The cursor goes back to where the row that is `typed` in had the
/// terminal keep it, in this frame or one before. None where nothing changed.
fn frame(before: &[String], now: &[String], whole: bool, typed: bool) -> Option<String> {
    let changed = |&at: &usize| whole || before.get(at) != now.get(at);
    let mut changed = (0..now.len()).filter(changed).peekable();
    changed.peek()?;
    let mut frame = String::from("\x1b[?2026h\x1b[?25l");
    if whole {
        frame.push_str("\x1b[H\x1b[J");
    }
    for at in changed {
        frame.push_str(&format!("\x1b[{};1H{}\x1b[K", at + 1, now[at]));
    }
    if typed {
        frame.push_str("\x1b8");
    }
    frame.push_str("\x1b[?25h\x1b[?2026l");
    Some(frame)
}
