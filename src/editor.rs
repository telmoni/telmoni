//! The terminal reader owns the editable line; the chat prints above it.
//! The board has the whole screen instead, while it shows.
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc::Sender};
use std::thread;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::signal::{Signal, kill};
use nix::sys::termios::{self, InputFlags, LocalFlags, SetArg, SpecialCharacterIndices, Termios};
use nix::unistd::Pid;
use rustyline::completion::Completer;
use rustyline::config::BellStyle;
use rustyline::highlight::Highlighter;
use rustyline::hint::{Hint, Hinter};
use rustyline::history::DefaultHistory;
use rustyline::validate::Validator;
use rustyline::{
    ColorMode, CompletionType, Config, Context, Editor, ExternalPrinter, Helper, Prompt,
    error::ReadlineError,
};

use crate::chat::board::{self, Key, fitted, wide};
use crate::chat::{Event, Name, Question};

/// What a message is asked for with.
const PROMPT: &str = "> ";

/// The most names listed under a draft at once.
const LISTED: usize = 8;

/// The widest the names' column is drawn.
const NAME_WIDTH: usize = 24;

/// How long a change of prompt waits for what was printed to be drawn.
const DRAWN: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Message,
    Answer(Question),
    /// Keys go to the board, which has the whole screen.
    Board,
    Stop,
}

struct State {
    wanted: Mode,
    reading: Option<Mode>,
    /// Whether anything was printed since a line was last drawn: it may be
    /// on the screen under the line being read.
    undrawn: bool,
}

type Control = Arc<(Mutex<State>, Condvar)>;

/// A message wanted, and no line read yet.
fn control() -> Control {
    Arc::new((
        Mutex::new(State {
            wanted: Mode::Message,
            reading: None,
            undrawn: false,
        }),
        Condvar::new(),
    ))
}

/// What the chat prints while the board has the screen, held until the chat
/// has it back; and the board's frame, until the board has it.
#[derive(Default)]
struct Held {
    /// Whether the board has the screen.
    board: bool,
    text: String,
    frame: Option<Vec<String>>,
}

type Hold = Arc<Mutex<Held>>;

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct Input {
    control: Control,
    hold: Hold,
    names: Arc<Mutex<Vec<Name>>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Input {
    pub(crate) fn start(
        sender: Sender<Event>,
        active: Arc<AtomicBool>,
        colour: bool,
    ) -> anyhow::Result<(Self, impl Write, impl Write)> {
        let config = Config::builder()
            // Each Tab writes one name, and is silent where none is listed.
            .completion_type(CompletionType::List)
            .bell_style(BellStyle::None)
            .color_mode(if colour {
                ColorMode::Forced
            } else {
                ColorMode::Disabled
            })
            .build();
        let mut editor = Editor::<Menu, DefaultHistory>::with_config(config)?;
        let names = Arc::new(Mutex::new(Vec::new()));
        let control = control();
        editor.set_helper(Some(Menu {
            names: Arc::clone(&names),
            active: true,
            size: (80, 24),
            steps: RefCell::new(None),
            shown: RefCell::new(Vec::new()),
            drafted: Cell::new(false),
        }));
        let hold = Hold::default();
        let printer = |editor: &mut Editor<Menu, DefaultHistory>| -> anyhow::Result<_> {
            let printer = editor.create_external_printer()?;
            Ok(Lines::new(printer, Arc::clone(&control), Arc::clone(&hold)))
        };
        let (output, hints) = (printer(&mut editor)?, printer(&mut editor)?);
        let (reader, holding) = (Arc::clone(&control), Arc::clone(&hold));
        active.store(true, Ordering::Release);
        let worker = thread::spawn(move || {
            read(&mut editor, &reader, &holding, &sender);
            active.store(false, Ordering::Release);
        });
        Ok((
            Self {
                control,
                hold,
                names,
                worker: Some(worker),
            },
            output,
            hints,
        ))
    }

    pub(crate) fn question(&self, question: Option<Question>) {
        self.change(question.map_or(Mode::Message, Mode::Answer));
    }

    /// Takes the names a line can start with, as the chat now has them.
    pub(crate) fn names(&self, names: Vec<Name>) {
        *locked(&self.names) = names;
    }

    /// Draws the board's `frame` on the whole screen, taking it from the
    /// line being read; or, with none, gives the screen back to the chat.
    pub(crate) fn board(&self, frame: Option<Vec<String>>) {
        let Some(frame) = frame else {
            if self.wanted() == Mode::Board {
                self.change(Mode::Message);
            }
            return;
        };
        {
            let mut held = locked(&self.hold);
            if held.board {
                draw(&mut io::stdout().lock(), &frame);
            } else {
                held.frame = Some(frame);
            }
        }
        self.change(Mode::Board);
    }

    fn wanted(&self) -> Mode {
        let (lock, _) = &*self.control;
        locked(lock).wanted
    }

    fn change(&self, mode: Mode) {
        let (lock, changed) = &*self.control;
        let mut state = locked(lock);
        if state.wanted == mode {
            return;
        }
        state.wanted = mode;
        // What was printed is drawn first: the line can then be taken off the screen.
        let drawn_by = Instant::now() + DRAWN;
        while state.reading.is_some_and(|reading| reading != mode) {
            // The board reads keys itself, and looks between them.
            let reading_line = state.reading != Some(Mode::Board);
            if reading_line && (!state.undrawn || Instant::now() >= drawn_by) {
                // Readline restores the terminal before acknowledging the new prompt.
                let _ = kill(Pid::this(), Signal::SIGINT);
            }
            (state, _) = changed
                .wait_timeout(state, Duration::from_millis(20))
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.change(Mode::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn read(
    editor: &mut Editor<Menu, DefaultHistory>,
    control: &Control,
    hold: &Hold,
    sender: &Sender<Event>,
) {
    let (lock, changed) = &**control;
    let mut messages = None;
    loop {
        let mode = {
            let mut state = locked(lock);
            if state.wanted == Mode::Stop {
                return;
            }
            let mode = state.wanted;
            state.reading = Some(mode);
            mode
        };
        let (prompt, question) = match mode {
            Mode::Answer((shown, prompt)) => {
                if messages.is_none() {
                    messages = Some(std::mem::take(editor.history_mut()));
                }
                (prompt, Some(shown))
            }
            Mode::Message => {
                if let Some(history) = messages.take() {
                    *editor.history_mut() = history;
                }
                (PROMPT, None)
            }
            Mode::Board => {
                if show_board(editor, control, hold, sender) {
                    continue;
                }
                return;
            }
            Mode::Stop => return,
        };
        let size = editor.dimensions();
        if let Some(menu) = editor.helper_mut() {
            menu.active = question.is_none();
            if let Some((columns, lines)) = size {
                menu.size = (columns.into(), lines.into());
            }
            menu.steps.take();
        }
        let result = editor.readline(&Drawn { prompt, control });
        let (listed, drafted) = editor.helper().map_or((0, false), |menu| {
            (menu.shown.take().len(), menu.drafted.take())
        });
        let mut state = locked(lock);
        // ⚠ Under the lock, which a print takes first, and with nothing printed under the line.
        if matches!(result, Err(ReadlineError::Interrupted)) && !state.undrawn {
            let mut out = io::stdout().lock();
            if listed > 0 {
                // Readline leaves an interrupted line's list drawn, the cursor under it.
                let _ = write!(out, "\x1b[{listed}A\r\x1b[J");
            } else if state.wanted != mode && !drafted {
                // A prompt the chat left with nothing typed at it would stay above the next.
                let _ = out.write_all(b"\x1b[1A\r\x1b[K");
            }
            let _ = out.flush();
        }
        state.reading = None;
        changed.notify_all();
        if state.wanted != mode {
            continue;
        }
        let event = match result {
            Ok(line) => {
                if question.is_none() {
                    let _ = editor.add_history_entry(&line);
                }
                Event::Edited(line, question)
            }
            Err(ReadlineError::Interrupted) => Event::Interrupt,
            Err(ReadlineError::Eof) => Event::InputClosed,
            Err(err) => Event::InputError(err.to_string()),
        };
        let done = matches!(event, Event::InputClosed | Event::InputError(_));
        if sender.send(event).is_err() || done {
            return;
        }
    }
}

/// How long a read of the terminal waits for a key, in tenths of a second:
/// what the chat wants of the screen is looked at between reads.
const KEY_WAIT: u8 = 1;

/// Reads that come back empty sooner than a read waits: the terminal has
/// gone.
const GONE_AFTER: usize = 3;

/// Shows the board until the chat wants something else of the screen: the
/// keys pressed go to the chat, and what it prints meanwhile is held, to be
/// printed once the screen is back. Whether the input is still there.
fn show_board(
    editor: &mut Editor<Menu, DefaultHistory>,
    control: &Control,
    hold: &Hold,
    sender: &Sender<Event>,
) -> bool {
    let (lock, changed) = &**control;
    let wanted = || locked(lock).wanted;
    let mut size = || {
        editor
            .dimensions()
            .map_or((80, 24), |(columns, lines)| (columns.into(), lines.into()))
    };
    let raw = Raw::take();
    {
        let mut held = locked(hold);
        let mut out = io::stdout().lock();
        // The screen the chat was on is kept, to come back to.
        let _ = out.write_all(b"\x1b[?1049h\x1b[?25l");
        draw(&mut out, &held.frame.take().unwrap_or_default());
        held.board = true;
    }
    let mut now = size();
    let mut open = sender.send(Event::Board(None, now)).is_ok();
    let (mut typed, mut quick) = (Vec::new(), 0);
    // A terminal that cannot be read a key at a time shows no board.
    if raw.is_none() {
        open = sender.send(Event::Board(Some(Key::Close), now)).is_ok();
    }
    while open && wanted() == Mode::Board {
        let Some(raw) = &raw else {
            let state = locked(lock);
            let _ = changed.wait_timeout(state, Duration::from_millis(20));
            continue;
        };
        let mut buffer = [0u8; 64];
        let began = Instant::now();
        let waited = match nix::unistd::read(raw.stdin.as_fd(), &mut buffer) {
            Ok(0) => {
                quick = if began.elapsed() < Duration::from_millis(50) {
                    quick + 1
                } else {
                    0
                };
                true
            }
            Ok(read) => {
                quick = 0;
                typed.extend_from_slice(buffer.get(..read).unwrap_or_default());
                false
            }
            Err(Errno::EINTR) => false,
            Err(_) => {
                quick = GONE_AFTER;
                true
            }
        };
        if quick >= GONE_AFTER {
            let _ = sender.send(Event::InputClosed);
            open = false;
            break;
        }
        for key in board::keys(&mut typed, waited) {
            open = open && sender.send(Event::Board(Some(key), now)).is_ok();
        }
        let then = size();
        if then != now {
            now = then;
            open = open && sender.send(Event::Board(None, now)).is_ok();
        }
    }
    {
        let mut held = locked(hold);
        let mut out = io::stdout().lock();
        let _ = out.write_all(b"\x1b[?25h\x1b[?1049l");
        let _ = out.flush();
        drop(raw);
        let _ = out.write_all(std::mem::take(&mut held.text).as_bytes());
        let _ = out.flush();
        held.board = false;
        held.frame = None;
    }
    locked(lock).reading = None;
    changed.notify_all();
    open
}

/// Draws `frame` over the whole screen, a line to a row.
fn draw(out: &mut impl Write, frame: &[String]) {
    let mut drawn = String::from("\x1b[H");
    for (at, line) in frame.iter().enumerate() {
        if at > 0 {
            drawn.push_str("\r\n");
        }
        drawn.push_str(line);
        drawn.push_str("\x1b[K");
    }
    drawn.push_str("\x1b[J");
    let _ = out.write_all(drawn.as_bytes());
    let _ = out.flush();
}

/// The terminal read a key at a time, as typed, with nothing echoed and
/// no key taken as a signal: as it was again when dropped.
struct Raw {
    stdin: io::Stdin,
    was: Termios,
}

impl Raw {
    /// The terminal taken so, where it can be.
    fn take() -> Option<Self> {
        let stdin = io::stdin();
        let was = termios::tcgetattr(stdin.as_fd()).ok()?;
        let mut raw = was.clone();
        raw.local_flags
            .remove(LocalFlags::ICANON | LocalFlags::ECHO | LocalFlags::ISIG | LocalFlags::IEXTEN);
        raw.input_flags.remove(InputFlags::IXON | InputFlags::ICRNL);
        let chars = &mut raw.control_chars;
        // A read waits for no key, and at most a while for one.
        if let Some(least) = chars.get_mut(SpecialCharacterIndices::VMIN as usize) {
            *least = 0;
        }
        if let Some(wait) = chars.get_mut(SpecialCharacterIndices::VTIME as usize) {
            *wait = KEY_WAIT;
        }
        termios::tcsetattr(stdin.as_fd(), SetArg::TCSANOW, &raw).ok()?;
        Some(Self { stdin, was })
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = termios::tcsetattr(self.stdin.as_fd(), SetArg::TCSANOW, &self.was);
    }
}

/// A prompt that tells when it is drawn: readline asks for it then, and
/// draws it under whatever of the chat's is on the screen.
struct Drawn<'a> {
    prompt: &'a str,
    control: &'a Control,
}

impl Prompt for Drawn<'_> {
    fn raw(&self) -> &str {
        let (lock, changed) = &**self.control;
        locked(lock).undrawn = false;
        changed.notify_all();
        self.prompt
    }
}

/// Lists the names a line can start with under a draft that begins one,
/// and writes the next of them for each Tab.
struct Menu {
    /// As the chat last told them.
    names: Arc<Mutex<Vec<Name>>>,
    /// An answer to a question names nothing.
    active: bool,
    /// The terminal's columns and lines, as the line began.
    size: (usize, usize),
    steps: RefCell<Option<Steps>>,
    /// Whether each row of the list last drawn is dimmed.
    shown: RefCell<Vec<bool>>,
    /// Whether anything is typed on the line as last drawn.
    drafted: Cell<bool>,
}

/// The draft Tab began from and the names it steps through, which stay as
/// they were then.
struct Steps {
    from: String,
    names: Vec<Name>,
    /// The one the draft now is; none back at the draft Tab began from.
    at: Option<usize>,
}

impl Steps {
    /// Whether `line` is the draft as Tab last wrote it.
    fn wrote(&self, line: &str) -> bool {
        match self.at.and_then(|at| self.names.get(at)) {
            Some(name) => line.strip_prefix('/') == Some(name.name.as_str()),
            None => line == self.from,
        }
    }
}

impl Menu {
    /// The name `line` is typing: what follows the `/` of a message that is
    /// one word so far, on one row, the cursor at its end.
    fn typed<'l>(&self, line: &'l str, pos: usize) -> Option<&'l str> {
        let name = line.strip_prefix('/')?;
        let fits = PROMPT.len() + line.chars().map(wide).sum::<usize>() < self.size.0;
        (self.active && pos == line.len() && fits && !name.contains(char::is_whitespace))
            .then_some(name)
    }

    fn told(&self) -> MutexGuard<'_, Vec<Name>> {
        locked(&self.names)
    }

    /// The draft Tab writes over `line`: the name after the one it is, the
    /// first when it is none of them, and after the last the draft Tab began
    /// from.
    fn step(&self, line: &str, pos: usize) -> Option<String> {
        let typed = self.typed(line, pos)?;
        let mut steps = self.steps.borrow_mut();
        let mut now = match steps.take().filter(|steps| steps.wrote(line)) {
            Some(steps) => steps,
            None => {
                let names = matching(&self.told(), typed);
                Steps {
                    from: line.to_owned(),
                    at: names.iter().position(|name| name.name == typed),
                    names,
                }
            }
        };
        if now.names.is_empty() {
            return None;
        }
        now.at = match now.at {
            Some(at) if at + 1 < now.names.len() => Some(at + 1),
            Some(_) => None,
            None => Some(0),
        };
        let draft = match now.at.and_then(|at| now.names.get(at)) {
            Some(name) => format!("/{}", name.name),
            None => now.from.clone(),
        };
        *steps = Some(now);
        Some(draft)
    }
}

impl Completer for Menu {
    type Candidate = String;

    // One candidate, which readline writes and reads on: stepping through
    // several, it would read keys alone, and the chat would wait behind it.
    fn complete(
        &self,
        line: &str,
        pos: usize,
        _: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<String>)> {
        Ok((0, self.step(line, pos).into_iter().collect()))
    }
}

/// The list under a draft, as readline draws it: nothing in it is the rest
/// of the draft.
struct Listed(String);

impl Hint for Listed {
    fn display(&self) -> &str {
        &self.0
    }

    fn completion(&self) -> Option<&str> {
        None
    }
}

impl Hinter for Menu {
    type Hint = Listed;

    fn hint(&self, line: &str, pos: usize, _: &Context<'_>) -> Option<Listed> {
        self.drafted.set(!line.is_empty());
        let mut shown = self.shown.borrow_mut();
        shown.clear();
        let typed = self.typed(line, pos)?;
        let steps = self.steps.borrow();
        let rows = match steps.as_ref().filter(|steps| steps.wrote(line)) {
            Some(steps) => rows(&steps.names, typed, self.size),
            None => rows(&matching(&self.told(), typed), typed, self.size),
        };
        let mut list = String::new();
        for (row, dim) in rows {
            list.push('\n');
            list.push_str(&row);
            shown.push(dim);
        }
        (!list.is_empty()).then_some(Listed(list))
    }
}

impl Highlighter for Menu {
    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        let shown = self.shown.borrow();
        if !shown.contains(&true) {
            return Cow::Borrowed(hint);
        }
        // Each row follows its newline.
        let rows = hint.split('\n').skip(1).zip(shown.iter());
        Cow::Owned(
            rows.map(|(row, dim)| {
                if *dim {
                    format!("\n\x1b[2m{row}\x1b[22m")
                } else {
                    format!("\n{row}")
                }
            })
            .collect(),
        )
    }
}

impl Validator for Menu {}

impl Helper for Menu {}

/// The names `typed` could become, in the order told: those that begin with
/// it, then those that hold it.
fn matching(names: &[Name], typed: &str) -> Vec<Name> {
    let typed = typed.to_lowercase();
    let (begin, hold): (Vec<&Name>, Vec<&Name>) = names
        .iter()
        .filter(|name| name.name.to_lowercase().contains(&typed))
        .partition(|name| name.name.to_lowercase().starts_with(&typed));
    begin.into_iter().chain(hold).cloned().collect()
}

/// The rows that list `names` under a draft typing `typed`, each with
/// whether it is dimmed: the name the draft already is marked and in sight,
/// as many as the terminal has lines for, and how many are left out. ⚠ No
/// row reaches the terminal's width: a wrapped one could not be cleared.
fn rows(names: &[Name], typed: &str, (columns, lines): (usize, usize)) -> Vec<(String, bool)> {
    // The draft's row and the last one are not the list's.
    let room = LISTED.min(lines.saturating_sub(2));
    if names.is_empty() || room == 0 {
        return Vec::new();
    }
    let marked = names.iter().position(|name| name.name == typed);
    let first = marked.map_or(0, |at| (at + 1).saturating_sub(room));
    let listed: Vec<(usize, &Name)> = names.iter().enumerate().skip(first).take(room).collect();
    let width = listed
        .iter()
        .map(|(_, name)| name.name.chars().count())
        .max()
        .unwrap_or(0)
        .min(NAME_WIDTH);
    let fitted = |row: &str| fitted(row, columns.saturating_sub(1)).trim_end().to_owned();
    let mut rows: Vec<(String, bool)> = listed
        .iter()
        .map(|(at, name)| {
            let mark = if marked == Some(*at) { '*' } else { ' ' };
            let row = format!("{mark} /{:<width$}  {}", name.name, name.about);
            (fitted(&row), name.dim)
        })
        .collect();
    let more = names.len() - listed.len();
    if more > 0 {
        let row = format!("  ({more} more: type more of the name, or step through them with Tab)");
        rows.push((fitted(&row), false));
    }
    rows
}

struct Lines<P: ExternalPrinter> {
    printer: P,
    pending: Vec<u8>,
    /// Told before anything is printed.
    control: Control,
    /// Takes what is printed while the board shows.
    hold: Hold,
}

impl<P: ExternalPrinter> Lines<P> {
    fn new(printer: P, control: Control, hold: Hold) -> Self {
        Self {
            printer,
            pending: Vec::new(),
            control,
            hold,
        }
    }
}

impl<P: ExternalPrinter> Write for Lines<P> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(bytes);
        if let Some(end) = self.pending.iter().rposition(|&b| b == b'\n') {
            let rest = self.pending.split_off(end + 1);
            let text = String::from_utf8_lossy(&self.pending).into_owned();
            // ⚠ Under the hold, which the board takes to take the screen
            // and give it back: nothing is printed over the board.
            let mut held = locked(&self.hold);
            if held.board {
                held.text.push_str(&text);
            } else {
                // ⚠ Not held while printing: the reader takes it to draw.
                let (lock, _) = &*self.control;
                locked(lock).undrawn = true;
                self.printer.print(text).map_err(io::Error::other)?;
            }
            self.pending = rest;
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rustyline::history::MemHistory;

    use super::*;

    fn name(name: &str, about: &str, dim: bool) -> Name {
        Name {
            name: name.to_owned(),
            about: about.to_owned(),
            dim,
        }
    }

    fn menu(names: &[Name], size: (usize, usize)) -> Menu {
        Menu {
            names: Arc::new(Mutex::new(names.to_vec())),
            active: true,
            size,
            steps: RefCell::new(None),
            shown: RefCell::new(Vec::new()),
            drafted: Cell::new(false),
        }
    }

    /// The list drawn under `line`, the cursor at its end.
    fn listed(menu: &Menu, line: &str) -> String {
        let history = MemHistory::new();
        let hint = menu.hint(line, line.len(), &Context::new(&history));
        hint.map_or_default(|hint| hint.display().to_owned())
    }

    fn named(names: &[Name]) -> Vec<&str> {
        names.iter().map(|name| name.name.as_str()).collect()
    }

    /// A draft is offered the names that begin with it before those that hold it, in any case.
    #[test]
    fn names_that_begin_with_the_draft_come_before_those_that_hold_it() {
        let names = [
            name("ask", "", false),
            name("large-model", "", false),
            name("model", "", false),
            name("Mode-2", "", false),
        ];
        let found = matching(&names, "MO");
        assert_eq!(named(&found), ["model", "Mode-2", "large-model"]);
        assert_eq!(matching(&names, "").len(), 4);
        assert!(matching(&names, "zz").is_empty());
    }

    /// A list fits the terminal: no row as wide as it, the name the draft is in sight, the rest counted.
    #[test]
    fn a_list_fits_the_terminal_and_keeps_the_name_the_draft_is_in_sight() {
        let names: Vec<Name> = (1..=12)
            .map(|n| name(&format!("n{n}"), "what it is, at some length", false))
            .collect();
        // Ten lines hold the draft, eight names and what is left out.
        let rows_of = |typed: &str, size| -> Vec<String> {
            let rows = rows(&names, typed, size);
            rows.into_iter().map(|(row, _)| row).collect()
        };
        let narrow = rows_of("n", (30, 10));
        assert_eq!(narrow.len(), 9);
        assert_eq!(narrow[0], "  /n1  what it is, at some le");
        assert_eq!(narrow[8], "  (4 more: type more of the n");
        assert!(narrow.iter().all(|row| row.chars().count() < 30));
        let far = rows_of("n11", (80, 10));
        assert_eq!(far[0], "  /n4   what it is, at some length");
        assert_eq!(far[7], "* /n11  what it is, at some length");
        assert_eq!(rows_of("n", (80, 5)).len(), 4);
        assert!(rows_of("n", (80, 2)).is_empty());
        // A character outside ASCII may be two columns wide.
        let wide = [name("日本", "語", false)];
        assert_eq!(rows(&wide, "", (9, 10)), [("  /日本".to_owned(), false)]);
    }

    /// Tab writes each name the draft could become in turn, then the draft, over the list as it was.
    #[test]
    fn tab_steps_through_the_names_and_back_to_the_draft() {
        let names = [
            name("model", "lists", false),
            name("ask", "reviews", false),
            name("large-model", "First", false),
        ];
        let menu = menu(&names, (80, 24));
        assert_eq!(menu.step("/mo", 3).as_deref(), Some("/model"));
        // What the chat tells meanwhile waits for the next draft.
        menu.told().clear();
        let marked = "\n* /model        lists\n  /large-model  First";
        assert_eq!(listed(&menu, "/model"), marked);
        assert_eq!(menu.step("/model", 6).as_deref(), Some("/large-model"));
        assert_eq!(menu.step("/large-model", 12).as_deref(), Some("/mo"));
        assert_eq!(listed(&menu, "/mo"), marked.replace('*', " "));
        assert_eq!(menu.step("/mo", 3).as_deref(), Some("/model"));
        assert_eq!(listed(&menu, "/mod"), "");

        // A draft that is a name already goes to the one after it.
        let menu = self::menu(&names, (80, 24));
        assert_eq!(menu.step("/model", 6).as_deref(), Some("/large-model"));
        for (line, pos) in [("/zz", 3), ("/model x", 8), ("/mo", 2), ("mo", 2)] {
            assert_eq!(menu.step(line, pos), None, "{line}");
        }
        assert_eq!(listed(&menu, "/model x"), "");
    }

    /// What is not ready is dimmed where the terminal takes colour, and an answer lists nothing.
    #[test]
    fn what_is_not_ready_is_dimmed_and_an_answer_lists_nothing() {
        let names = [
            name("model", "lists", false),
            name("vault", "signed out", true),
        ];
        let mut menu = menu(&names, (80, 24));
        let plain = listed(&menu, "/");
        assert_eq!(plain, "\n  /model  lists\n  /vault  signed out");
        assert_eq!(
            menu.highlight_hint(&plain),
            "\n  /model  lists\n\u{1b}[2m  /vault  signed out\u{1b}[22m"
        );
        // A draft too long for its row has no list under it.
        menu.size = (8, 24);
        assert_eq!(listed(&menu, "/model"), "");
        menu.size = (80, 24);
        menu.active = false;
        assert_eq!(listed(&menu, "/"), "");
        assert_eq!(menu.step("/", 1), None);
    }

    struct Printed(Vec<String>);

    impl ExternalPrinter for Printed {
        fn print(&mut self, text: String) -> rustyline::Result<()> {
            self.0.push(text);
            Ok(())
        }
    }

    /// What is printed, a whole line at a time, counts as not yet drawn until the prompt next is.
    #[test]
    fn what_is_printed_is_undrawn_until_the_prompt_is_drawn() {
        let control = control();
        let undrawn = || control.0.lock().unwrap().undrawn;
        let mut lines = Lines::new(Printed(Vec::new()), Arc::clone(&control), Hold::default());
        lines.write_all(b"half").unwrap();
        assert!(!undrawn() && lines.printer.0.is_empty());
        lines.write_all(b" a line\nand").unwrap();
        assert!(undrawn());
        assert_eq!(lines.printer.0, ["half a line\n"]);
        let prompt = Drawn {
            prompt: PROMPT,
            control: &control,
        };
        assert_eq!(prompt.raw(), PROMPT);
        assert!(!undrawn());
    }

    /// A frame given before the board has the screen is kept for it, what
    /// is printed while the board has it is held, and with no frame the
    /// chat wants its line back.
    #[test]
    fn the_board_keeps_its_frame_holds_what_is_printed_and_gives_the_line_back() {
        let input = Input {
            control: control(),
            hold: Hold::default(),
            names: Arc::default(),
            worker: None,
        };
        let wanted = || input.control.0.lock().unwrap().wanted;
        let mut lines = Lines::new(
            Printed(Vec::new()),
            Arc::clone(&input.control),
            Arc::clone(&input.hold),
        );
        input.board(Some(vec!["Board".to_owned()]));
        assert!(wanted() == Mode::Board);
        assert_eq!(locked(&input.hold).frame, Some(vec!["Board".to_owned()]));
        // As the reader marks it once it has drawn that frame.
        locked(&input.hold).board = true;
        lines.write_all(b"said meanwhile\n").unwrap();
        assert!(lines.printer.0.is_empty());
        assert_eq!(locked(&input.hold).text, "said meanwhile\n");
        input.board(None);
        assert!(wanted() == Mode::Message);
    }
}
