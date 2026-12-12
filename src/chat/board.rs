//! The board: the chat on a terminal's whole screen, each of its agents,
//! reviews and runs with what it works on and how it stands, and the turns
//! of one opened with a key. ⚠ Drawn from what the chat holds: opening it
//! sends no agent anything.

use crate::acp::protocol;
use crate::transport::printable;
use anyhow::Result;

use super::changes::most;
use super::{Beside, Chat, Entry, Role, Screen, Seat, Turn};

/// A key the board takes, as a terminal reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    /// Opens the turns of the one picked.
    Open,
    /// Back from its turns to the list, and from the list to the chat.
    Back,
    /// Back to the chat from anywhere on the board.
    Close,
}

/// What the board says it is, and how it is used, above all else on it.
const HEAD: &str = "Board · Up and Down pick · Enter opens one · q goes back to the chat";

/// What `/board` is told where no terminal can show it.
const NO_BOARD: &str =
    "(the board needs the chat at a terminal: /runs lists the writer, and each review and run)";

/// One agent, review or run, as the board lists it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Row {
    /// Who it is, as the chat names it.
    pub(super) who: String,
    pub(super) state: String,
    /// What it works on: its task's first line, where it has one.
    pub(super) task: String,
    /// What it waits on the person for.
    pub(super) waits: Option<String>,
    /// Its plan, as it last reported it.
    pub(super) plan: Vec<Step>,
    /// The files it changed, as far as the chat knows.
    pub(super) files: Option<String>,
    /// What it said it used.
    pub(super) used: Option<String>,
    /// Its turns, oldest first, each what it was asked and what it said:
    /// left out of every row but the one whose turns are open.
    pub(super) turns: Vec<String>,
}

/// One step of an agent's plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Step {
    pub(super) text: String,
    /// `completed`, `in_progress` or `pending`, as the protocol has it.
    pub(super) status: String,
}

/// The steps of the plan an agent reported.
pub(super) fn steps(plan: &protocol::Plan) -> Vec<Step> {
    let status = |entry: &protocol::PlanEntry| match entry.status {
        protocol::PlanEntryStatus::Completed => "completed",
        protocol::PlanEntryStatus::InProgress => "in_progress",
        _ => "pending",
    };
    plan.entries
        .iter()
        .map(|entry| Step {
            text: printable(&entry.content),
            status: status(entry).to_owned(),
        })
        .collect()
}

/// Where the board is: the row picked, whose turns are open and how far
/// they are scrolled, and the terminal it is drawn on.
#[derive(Debug, Default)]
pub(super) struct Board {
    picked: usize,
    open: Option<usize>,
    /// The first line shown of the turns open, once scrolled from their end.
    from: Option<usize>,
    /// The terminal's columns and lines, once it has said.
    size: Option<(usize, usize)>,
    /// The frame last drawn: the same is not drawn again.
    drawn: Vec<String>,
}

impl Board {
    /// The row whose turns are open.
    pub(super) fn open(&self) -> Option<usize> {
        self.open
    }

    /// Takes the terminal's `size`, and `key` where one was pressed, with
    /// `rows` listed: whether the board stays.
    pub(super) fn key(&mut self, key: Option<Key>, size: (usize, usize), rows: &[Row]) -> bool {
        self.size = Some(size);
        let Some(key) = key else {
            return true;
        };
        let last = rows.len().saturating_sub(1);
        let page = self.page();
        match (self.open, key) {
            (_, Key::Close) | (None, Key::Back) => return false,
            (Some(_), Key::Back) => {
                self.open = None;
                self.from = None;
            }
            (None, Key::Open) => {
                if !rows.is_empty() {
                    self.open = Some(self.picked.min(last));
                    self.from = None;
                }
            }
            (None, Key::Up) => self.picked = self.picked.saturating_sub(1),
            (None, Key::Down) => self.picked = (self.picked + 1).min(last),
            // A row takes two lines at most: a page holds half as many.
            (None, Key::PageUp) => self.picked = self.picked.saturating_sub(page / 2),
            (None, Key::PageDown) => self.picked = (self.picked + page / 2).min(last),
            (None, Key::Home) => self.picked = 0,
            (None, Key::End) => self.picked = last,
            (Some(open), key) => {
                let end = self.opened(rows.get(open)).len().saturating_sub(page);
                let from = self.from.unwrap_or(end).min(end);
                let from = match key {
                    Key::Up => from.saturating_sub(1),
                    Key::Down => from + 1,
                    Key::PageUp => from.saturating_sub(page),
                    Key::PageDown => from + page,
                    Key::Home => 0,
                    _ => end,
                };
                // At the end, it stays there as more is said.
                self.from = (from < end).then_some(from);
            }
        }
        true
    }

    /// The board's screen for `rows` as they are, unless it is the one drawn
    /// last or the terminal has not said its size.
    pub(super) fn frame(&mut self, rows: &[Row]) -> Option<Vec<String>> {
        let (_, lines) = self.size?;
        self.picked = self.picked.min(rows.len().saturating_sub(1));
        let frame = match self.open.and_then(|open| rows.get(open)) {
            Some(row) => self.turns_of(row, lines),
            None => {
                self.open = None;
                self.listed(rows, lines)
            }
        };
        if frame == self.drawn {
            return None;
        }
        self.drawn.clone_from(&frame);
        Some(frame)
    }

    /// The lines that fit under the board's first.
    fn page(&self) -> usize {
        self.size
            .map_or(1, |(_, lines)| lines.saturating_sub(1))
            .max(1)
    }

    /// The columns a line may take: short of the terminal's last, where a
    /// character would move the cursor to the next line.
    fn width(&self) -> usize {
        self.size
            .map_or(80, |(columns, _)| columns.saturating_sub(1))
            .max(2)
    }

    /// The rows listed, as many as `lines` hold, the one picked in sight.
    fn listed(&self, rows: &[Row], lines: usize) -> Vec<String> {
        let width = self.width();
        let mut drawn = vec![fitted(HEAD, width).to_owned()];
        // Each row is its first line, and a second that says more where
        // there is more to say.
        let shown: Vec<Vec<String>> = rows.iter().map(described).collect();
        let room = lines.saturating_sub(1);
        // From the picked row back, as many rows as fit; then on from it.
        let mut first = self.picked;
        let mut used = shown.get(first).map_or(0, Vec::len);
        while first > 0 {
            let more = shown.get(first - 1).map_or(0, Vec::len);
            if used + more > room {
                break;
            }
            first -= 1;
            used += more;
        }
        for (at, row) in shown.iter().enumerate().skip(first) {
            if drawn.len() + row.len() > lines.max(2) {
                break;
            }
            for (line, text) in row.iter().enumerate() {
                let mark = if line == 0 && at == self.picked {
                    "> "
                } else {
                    "  "
                };
                drawn.push(format!("{mark}{}", fitted(text, width - 2)));
            }
        }
        drawn
    }

    /// The turns of `row`, as many lines as fit: from where they were
    /// scrolled to, or their end.
    fn turns_of(&self, row: &Row, lines: usize) -> Vec<String> {
        let head = format!("{} · Up and Down scroll · q goes back to the list", row.who);
        let mut drawn = vec![fitted(&head, self.width()).to_owned()];
        let all = self.opened(Some(row));
        let page = lines.saturating_sub(1).max(1);
        let end = all.len().saturating_sub(page);
        let from = self.from.unwrap_or(end).min(end);
        drawn.extend(all.into_iter().skip(from).take(page));
        drawn
    }

    /// What opening `row` shows, wrapped to the terminal's width: how it
    /// stands, its plan, the files it changed and its use, then its turns,
    /// a blank line before each.
    fn opened(&self, row: Option<&Row>) -> Vec<String> {
        let Some(row) = row else {
            return Vec::new();
        };
        let mut about = vec![described(row).first().cloned().unwrap_or_default()];
        if let Some(waits) = &row.waits {
            about.push(format!("waits for you: {waits}"));
        }
        if !row.plan.is_empty() {
            about.push(format!("plan: {}", planned(&row.plan)));
            for step in &row.plan {
                let status = match step.status.as_str() {
                    "completed" => "done ",
                    "in_progress" => "now  ",
                    _ => "to do",
                };
                about.push(format!("  {status}  {}", step.text));
            }
        }
        if let Some(files) = &row.files {
            about.push(format!("files: {files}"));
        }
        if let Some(used) = &row.used {
            about.push(format!("used: {used}"));
        }
        let mut blocks = vec![about.join("\n")];
        blocks.extend(row.turns.iter().cloned());
        let width = self.width();
        let mut lines = Vec::new();
        for block in blocks {
            if !lines.is_empty() {
                lines.push(String::new());
            }
            for line in block.lines() {
                lines.extend(wrapped(&printable(&line.replace('\t', "    ")), width));
            }
        }
        lines
    }
}

/// The lines that list `row`: who it is, how it stands and what it works
/// on; then what it waits for, its plan, its files and its use, where any
/// is known.
fn described(row: &Row) -> Vec<String> {
    let mut first = format!("{} · {}", row.who, row.state);
    if !row.task.is_empty() {
        first.push_str("  ");
        first.push_str(&row.task);
    }
    let mut more = Vec::new();
    if let Some(waits) = &row.waits {
        more.push(format!("waits for you: {waits}"));
    }
    if !row.plan.is_empty() {
        more.push(format!("plan: {}", planned(&row.plan)));
    }
    if let Some(files) = &row.files {
        more.push(format!("files: {files}"));
    }
    if let Some(used) = &row.used {
        more.push(format!("used: {used}"));
    }
    let mut described = vec![printable(&first)];
    if !more.is_empty() {
        described.push(format!("  {}", printable(&more.join(" · "))));
    }
    described
}

/// A plan in a few words: how many of its steps are done, and the one under
/// way.
fn planned(plan: &[Step]) -> String {
    let done = plan
        .iter()
        .filter(|step| step.status == "completed")
        .count();
    let mut line = format!("{done} of {} done", plan.len());
    if let Some(now) = plan.iter().find(|step| step.status == "in_progress") {
        line.push_str(&format!(", now: {}", now.text));
    }
    line
}

/// The columns `c` may take: a character outside ASCII is counted as two,
/// the widest a terminal draws one.
pub(crate) fn wide(c: char) -> usize {
    if c.is_ascii() { 1 } else { 2 }
}

/// As much of `row` as surely fits `columns`.
pub(crate) fn fitted(row: &str, columns: usize) -> &str {
    let mut used = 0;
    for (at, c) in row.char_indices() {
        used += wide(c);
        if used > columns {
            return row.get(..at).unwrap_or(row);
        }
    }
    row
}

/// `line` in rows that fit `width`, broken after a space where one fits.
fn wrapped(line: &str, width: usize) -> Vec<String> {
    let width = width.max(2);
    let mut rows = Vec::new();
    let mut rest = line;
    loop {
        let fits = fitted(rest, width);
        if fits.len() == rest.len() {
            rows.push(rest.to_owned());
            return rows;
        }
        let cut = fits
            .rfind(' ')
            .filter(|at| *at > 0)
            .map_or(fits.len(), |at| at + 1);
        let Some((row, more)) = rest.split_at_checked(cut) else {
            rows.push(fits.to_owned());
            return rows;
        };
        rows.push(row.trim_end().to_owned());
        rest = more;
    }
}

/// The keys at the front of `typed`, taken from it: the start of a key not
/// yet all read stays for the rest, unless nothing more came in time, when
/// an escape alone is a key of its own.
pub(crate) fn keys(typed: &mut Vec<u8>, waited: bool) -> Vec<Key> {
    let mut keys = Vec::new();
    let mut at = 0;
    while let Some(rest) = typed.get(at..).filter(|rest| !rest.is_empty()) {
        match one(rest) {
            Some((key, used)) => {
                keys.extend(key);
                at += used;
            }
            None if waited => {
                keys.push(Key::Back);
                at = typed.len();
            }
            None => break,
        }
    }
    typed.drain(..at.min(typed.len()));
    keys
}

/// The key `typed` begins with, if it is one the board takes, and how many
/// bytes it is; none while it may be the start of one not yet all read.
fn one(typed: &[u8]) -> Option<(Option<Key>, usize)> {
    match typed {
        [] | [b'\x1b'] | [b'\x1b', b'[' | b'O'] => None,
        [b'\x1b', b'[', rest @ ..] => {
            // Its parameters, then the byte that ends it.
            let end = rest.iter().position(|b| (0x40..=0x7e).contains(b))?;
            let key = match (rest.get(..end)?, rest.get(end)?) {
                (b"" | b"1", b'A') => Some(Key::Up),
                (b"" | b"1", b'B') => Some(Key::Down),
                (b"5", b'~') => Some(Key::PageUp),
                (b"6", b'~') => Some(Key::PageDown),
                (b"" | b"1", b'H') | (b"1" | b"7", b'~') => Some(Key::Home),
                (b"" | b"1", b'F') | (b"4" | b"8", b'~') => Some(Key::End),
                _ => None,
            };
            Some((key, end + 3))
        }
        [b'\x1b', b'O', end, ..] => {
            let key = match end {
                b'A' => Some(Key::Up),
                b'B' => Some(Key::Down),
                b'H' => Some(Key::Home),
                b'F' => Some(Key::End),
                _ => None,
            };
            Some((key, 3))
        }
        // An escape not starting a key is one alone.
        [b'\x1b', ..] => Some((Some(Key::Back), 1)),
        [b'\r' | b'\n', ..] => Some((Some(Key::Open), 1)),
        [b'q' | b'Q', ..] => Some((Some(Key::Back), 1)),
        // Interrupt, which on the board reaches it as a key.
        [b'\x03', ..] => Some((Some(Key::Close), 1)),
        [_, ..] => Some((None, 1)),
    }
}

/// Whose a row of the board is.
enum Whose<'s> {
    Seat(&'s Seat),
    /// A review or a run, by its number.
    Beside(usize),
}

impl Chat<'_> {
    /// `/board`: the board takes the screen, where a terminal can show it.
    pub(super) fn board_asked(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        if screen.board.is_none() {
            return screen.aside(NO_BOARD);
        }
        screen.end_line()?;
        self.runs_named();
        self.board = Some(Board::default());
        // A frame with nothing in it takes the screen: the terminal then
        // says its size, and the board is drawn to fit it.
        if let Some(show) = screen.board.as_mut() {
            show(Some(Vec::new()));
        }
        Ok(())
    }

    /// Takes `key`, pressed on the board, or none when the board is to be
    /// drawn again, on a terminal of `size`.
    pub(super) fn board_key(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: Option<&Turn>,
        key: Option<Key>,
        size: (usize, usize),
    ) {
        // One pressed as the board closed has nothing left to act on.
        let Some(mut board) = self.board.take() else {
            return;
        };
        let rows = self.rows(turn, board.open());
        if board.key(key, size, &rows) {
            self.board = Some(board);
            self.draw_board(screen, turn);
        } else if let Some(show) = screen.board.as_mut() {
            show(None);
        }
    }

    /// Draws the board again, where what it shows has changed.
    pub(super) fn draw_board(&mut self, screen: &mut Screen<'_, '_>, turn: Option<&Turn>) {
        let Some(open) = self.board.as_ref().map(Board::open) else {
            return;
        };
        let rows = self.rows(turn, open);
        let frame = self.board.as_mut().and_then(|board| board.frame(&rows));
        if let (Some(frame), Some(show)) = (frame, screen.board.as_mut()) {
            show(Some(frame));
        }
    }

    /// Gives the screen back to the chat, where the board has it.
    pub(super) fn close_board(&mut self, screen: &mut Screen<'_, '_>) {
        if self.board.take().is_some()
            && let Some(show) = screen.board.as_mut()
        {
            show(None);
        }
    }

    /// The board's rows: the writer, the other agents started, then each
    /// review and run by its number; the turns of the one at `open` alone.
    fn rows(&self, turn: Option<&Turn>, open: Option<usize>) -> Vec<Row> {
        let mut seats: Vec<&Seat> = self.seats.iter().collect();
        // The writer first, the others in the order they were started.
        seats.sort_by_key(|seat| seat.slot != self.current);
        let mut rows: Vec<(Row, Whose<'_>)> = seats
            .into_iter()
            .map(|seat| (self.seat_row(seat, turn), Whose::Seat(seat)))
            .collect();
        for (index, one) in self.runs.iter().enumerate() {
            let id = index + 1;
            let row = match one {
                Beside::Review(review) => review.row(id),
                Beside::Run(run) => {
                    let asks = self.asks.iter().find(|(asking, _)| *asking == id);
                    run.row(id, asks.map(|(_, ask)| ask.title.as_str()))
                }
            };
            rows.push((row, Whose::Beside(id)));
        }
        if let Some((row, whose)) = open.and_then(|at| rows.get_mut(at)) {
            row.turns = match whose {
                Whose::Seat(seat) => self.seat_turns(seat, turn),
                Whose::Beside(id) => self.beside_turns(*id),
            };
        }
        rows.into_iter().map(|(row, _)| row).collect()
    }

    /// How the board lists `seat`, an agent the chat started.
    fn seat_row(&self, seat: &Seat, turn: Option<&Turn>) -> Row {
        let writing = seat.slot == self.current;
        let own = turn.filter(|turn| turn.slot == seat.slot);
        let mut files: Vec<String> = Vec::new();
        for entry in &self.record.entries {
            if let Entry::Agent {
                by,
                files: changed,
                review: false,
                ..
            } = entry
                && signed_by(by, &seat.title)
            {
                for file in changed {
                    if !files.contains(file) {
                        files.push(file.clone());
                    }
                }
            }
        }
        let used = self
            .used
            .iter()
            .find(|used| used.id == seat.id && used.role == Role::Writer);
        Row {
            who: if writing {
                format!("Writer · {}", seat.signed())
            } else {
                seat.signed()
            },
            state: if seat.stopped {
                "stopped".to_owned()
            } else if writing {
                self.writer_state(own).to_owned()
            } else {
                "idle".to_owned()
            },
            task: own.map_or_default(|turn| first_line(&turn.task)),
            waits: own
                .and_then(|turn| turn.asks.front())
                .map(|ask| ask.title.clone()),
            plan: seat.plan.clone(),
            files: (!files.is_empty()).then(|| most(&files)),
            used: used.and_then(|used| used.short("turn")),
            turns: Vec::new(),
        }
    }

    /// The turns of `seat`, oldest first: what the person sent it, what it
    /// said, and what it has said in the turn going.
    fn seat_turns(&self, seat: &Seat, turn: Option<&Turn>) -> Vec<String> {
        let mut turns: Vec<String> = Vec::new();
        for entry in &self.record.entries {
            match entry {
                Entry::Developer { to, text } if *to == seat.title => {
                    turns.push(format!("> {text}"));
                }
                Entry::Agent {
                    by,
                    text,
                    review: false,
                    ..
                } if signed_by(by, &seat.title) => turns.push(format!("[{by}]\n{text}")),
                _ => {}
            }
        }
        if let Some(turn) = turn.filter(|turn| turn.slot == seat.slot && !turn.said.is_empty()) {
            turns.push(format!("[{} · so far]\n{}", seat.signed(), turn.said));
        }
        turns
    }

    /// The turns of the review or run numbered `id`: what it was asked, then
    /// each of its turns as recorded, and what it has said in the turn going.
    fn beside_turns(&self, id: usize) -> Vec<String> {
        let Some(one) = super::nth(&self.runs, id) else {
            return Vec::new();
        };
        let (asked, going) = match one {
            Beside::Review(review) => (review.asked(), review.going()),
            Beside::Run(run) => (run.asked(), run.going()),
        };
        let mut asked = asked.into_iter();
        let mut turns: Vec<String> = asked
            .next()
            .into_iter()
            .map(|task| format!("> {task}"))
            .collect();
        for entry in &self.record.entries {
            if let Entry::Agent {
                by,
                text,
                beside: Some(from),
                ..
            } = entry
                && *from == id
            {
                turns.push(format!("[{by}]\n{text}"));
                // What it was sent back to work with follows the turn it ended.
                turns.extend(asked.next().map(|message| format!("> {message}")));
            }
        }
        if let Some(going) = going {
            turns.push(format!("[so far]\n{going}"));
        }
        turns
    }
}

/// Whether a turn signed `by` is the agent titled `title`'s, on any model.
pub(super) fn signed_by(by: &str, title: &str) -> bool {
    by == title
        || by
            .strip_prefix(title)
            .is_some_and(|rest| rest.starts_with(" · "))
}

/// The first line of `text`, made printable.
pub(crate) fn first_line(text: &str) -> String {
    printable(text.lines().next().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn row(who: &str, state: &str) -> Row {
        Row {
            who: who.to_owned(),
            state: state.to_owned(),
            ..Row::default()
        }
    }

    fn step(text: &str, status: &str) -> Step {
        Step {
            text: text.to_owned(),
            status: status.to_owned(),
        }
    }

    /// Keys come as a terminal sends them, several to a read, the start of
    /// one waiting for its rest, and an escape alone a key once nothing
    /// follows it in time.
    #[test]
    fn keys_are_read_as_a_terminal_sends_them() {
        use Key::*;
        let mut typed =
            b"\x1b[A\x1b[B\x1bOA\x1bOB\x1b[5~\x1b[6~\x1b[H\x1b[1~\x1bOF\x1b[4~\r\nqQ\x03x\x1b[C"
                .to_vec();
        assert_eq!(
            keys(&mut typed, false),
            [
                Up, Down, Up, Down, PageUp, PageDown, Home, Home, End, End, Open, Open, Back, Back,
                Close
            ]
        );
        assert!(typed.is_empty());
        let mut typed = b"\x1b[".to_vec();
        assert_eq!(keys(&mut typed, false), []);
        assert_eq!(typed, b"\x1b[");
        typed.push(b'B');
        assert_eq!(keys(&mut typed, false), [Down]);
        let mut typed = b"\x1b".to_vec();
        assert_eq!(keys(&mut typed, false), []);
        assert_eq!(keys(&mut typed, true), [Back]);
        assert!(typed.is_empty());
        // An escape that starts no key is one, and what follows is read on.
        let mut typed = b"\x1bq".to_vec();
        assert_eq!(keys(&mut typed, false), [Back, Back]);
    }

    /// A line too long for the screen is broken after a space, or within a
    /// word with none, a character outside ASCII taken as two columns.
    #[test]
    fn a_long_line_is_wrapped_to_the_width() {
        assert_eq!(wrapped("one two three", 8), ["one two", "three"]);
        assert_eq!(wrapped("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrapped(" abcdef", 3), [" ab", "cde", "f"]);
        assert_eq!(wrapped("", 4), [""]);
        assert_eq!(wrapped("日本語", 4), ["日本", "語"]);
        assert_eq!(fitted("日本語", 5), "日本");
    }

    /// A plan is its steps as the agent reported them, made printable, and
    /// in a few words how far it has got.
    #[test]
    fn a_plan_is_its_steps_as_reported() {
        let read = |plan| serde_json::from_value::<protocol::Plan>(plan).unwrap();
        let update = read(json!({ "entries": [
            { "content": "read\u{7}", "priority": "high", "status": "completed" },
            { "content": "write", "priority": "medium", "status": "in_progress" },
            { "content": "test", "priority": "low", "status": "pending" },
            { "priority": "low", "status": "pending" },
        ] }));
        let plan = steps(&update);
        assert_eq!(
            plan,
            [
                step("read", "completed"),
                step("write", "in_progress"),
                step("test", "pending")
            ]
        );
        assert_eq!(planned(&plan), "1 of 3 done, now: write");
        assert_eq!(steps(&read(json!({ "entries": [] }))), []);
    }

    /// The list marks the one picked and keeps it in sight, says more of a
    /// row on a line under it, and draws nothing unchanged or before the
    /// terminal has said its size.
    #[test]
    fn the_list_keeps_the_one_picked_in_sight() {
        let mut rows: Vec<Row> = (1..=6)
            .map(|n| row(&format!("#{n} · run · Runner"), "working"))
            .collect();
        rows[0].task = "fix the parser".to_owned();
        rows[0].used = Some("7 tokens in 1 turn".to_owned());
        let mut board = Board::default();
        assert_eq!(board.frame(&rows), None);
        assert!(board.key(None, (100, 6), &rows));
        let first = [
            HEAD,
            "> #1 · run · Runner · working  fix the parser",
            "    used: 7 tokens in 1 turn",
            "  #2 · run · Runner · working",
            "  #3 · run · Runner · working",
            "  #4 · run · Runner · working",
        ];
        assert_eq!(board.frame(&rows).unwrap(), first);
        assert_eq!(board.frame(&rows), None);
        assert!(board.key(Some(Key::End), (100, 6), &rows));
        let last = [
            HEAD,
            "  #2 · run · Runner · working",
            "  #3 · run · Runner · working",
            "  #4 · run · Runner · working",
            "  #5 · run · Runner · working",
            "> #6 · run · Runner · working",
        ];
        assert_eq!(board.frame(&rows).unwrap(), last);
        assert!(board.key(Some(Key::Up), (100, 6), &rows));
        assert_eq!(
            board.frame(&rows).unwrap()[4],
            "> #5 · run · Runner · working"
        );
        // A page up is half as many rows as lines, the first row taking two.
        assert!(board.key(Some(Key::PageUp), (100, 6), &rows));
        assert_eq!(
            board.frame(&rows).unwrap()[4],
            "> #3 · run · Runner · working"
        );
        assert!(board.key(Some(Key::Home), (100, 6), &rows));
        assert_eq!(board.frame(&rows).unwrap(), first);
        assert!(board.key(Some(Key::PageDown), (100, 6), &rows));
        assert_eq!(
            board.frame(&rows).unwrap()[4],
            "> #3 · run · Runner · working"
        );
        // On a narrow terminal each line is cut short of its last column.
        assert!(board.key(Some(Key::Home), (24, 6), &rows));
        let narrow = board.frame(&rows).unwrap();
        // A character outside ASCII is taken as two columns: the dot does not fit.
        assert_eq!(narrow[1], "> #1 · run · Runner ");
        assert!(
            narrow
                .iter()
                .all(|line| line.chars().map(wide).sum::<usize>() < 24)
        );
        // Back, or an interrupt, from the list is back to the chat.
        assert!(!board.key(Some(Key::Back), (100, 6), &rows));
        assert!(!board.key(Some(Key::Close), (100, 6), &rows));
    }

    /// A row opened shows how it stands, its plan whole and its turns from
    /// their end, as many as fit; Up scrolls back, Down to the end again,
    /// and Back returns to the list.
    #[test]
    fn a_row_opened_shows_its_plan_and_its_turns_from_their_end() {
        let mut run = row("#1 · run · Runner", "finished");
        run.task = "look".to_owned();
        run.plan = vec![step("read", "completed"), step("write", "in_progress")];
        run.files = Some("changed a.txt".to_owned());
        run.turns = vec![
            "> look".to_owned(),
            "[Runner · run #1]\nRun task: look\nfinished\nall\tread".to_owned(),
        ];
        let rows = vec![row("Writer · Fake", "idle"), run];
        let mut board = Board::default();
        assert!(board.key(None, (100, 10), &rows));
        assert!(board.key(Some(Key::Down), (100, 10), &rows));
        assert!(board.key(Some(Key::Open), (100, 10), &rows));
        assert_eq!(board.open(), Some(1));
        let head = "#1 · run · Runner · Up and Down scroll · q goes back to the list";
        assert_eq!(
            board.frame(&rows).unwrap(),
            [
                head,
                "  now    write",
                "files: changed a.txt",
                "",
                "> look",
                "",
                "[Runner · run #1]",
                "Run task: look",
                "finished",
                "all    read",
            ]
        );
        assert!(board.key(Some(Key::Up), (100, 10), &rows));
        assert!(board.key(Some(Key::Up), (100, 10), &rows));
        let back = board.frame(&rows).unwrap();
        assert_eq!(
            back[1..3],
            ["plan: 1 of 2 done, now: write", "  done   read"]
        );
        assert_eq!(back[9], "Run task: look");
        assert!(board.key(Some(Key::Home), (100, 10), &rows));
        let top = board.frame(&rows).unwrap();
        assert_eq!(top[1], "#1 · run · Runner · finished  look");
        assert_eq!(top[9], "[Runner · run #1]");
        assert!(board.key(Some(Key::End), (100, 10), &rows));
        assert_eq!(board.frame(&rows).unwrap()[9], "all    read");
        assert!(board.key(Some(Key::Back), (100, 10), &rows));
        assert_eq!(board.open(), None);
        assert_eq!(
            board.frame(&rows).unwrap()[2],
            "> #1 · run · Runner · finished  look"
        );
        // An interrupt leaves the board from the turns too.
        assert!(board.key(Some(Key::Open), (100, 10), &rows));
        assert!(!board.key(Some(Key::Close), (100, 10), &rows));
    }
}
