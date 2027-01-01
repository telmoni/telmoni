//! A terminal view of the chat. Questions have their own area: text from an
//! agent cannot move a question off the screen or supply one of its answers.

use std::collections::HashMap;
use std::io;
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::Event;
use super::call::on_one_line;
use super::look::{Paint, Row, Tone};
use super::names::{command, stops};
use super::screen::{lines, question, tool_row};
use super::who::{NEXT, Who};
use crate::acp::event::{AgentEvent, Ending, Permission, Source, Stop};
use crate::text::{
    drawn_wide, end_of, folded, folded_safely, is_drawn_wide, printable, start_of, untabbed,
    widest, width,
};

/// Keys the interactive screen uses. The terminal owns Ctrl-C and EOF.
pub enum Key {
    Text(char),
    Backspace,
    Delete,
    /// Deletes the word before the cursor.
    Word,
    /// Deletes what is behind the cursor.
    Rest,
    Clear,
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    Next,
    /// Another mode of the agent that the next message goes to.
    Mode,
    /// The terminal draws signs twice as wide that most draw as wide as any.
    Wide,
    /// One row of the chat. Most terminals send these for the mouse wheel too.
    Up,
    Down,
    PageUp,
    PageDown,
    Enter,
}

type Painter = Box<dyn FnMut(&[Row]) -> io::Result<()> + Send>;

/// From how many rows on there is room for blank rows, and for the lines around
/// the message box.
const ROOMY: usize = 14;

/// How many rows of the chat are to be seen with a question about it: with less,
/// scrolling back takes the room of the question for a while.
const SEEN: usize = 3;

/// What stands beside each row of an agent's words and work, in its colour. ⚠
/// Nothing of this program's own has it: that is how the two are told apart.
const BAR: &str = "│ ";

/// What stands before an agent's name above its words. ⚠ Nothing of this
/// program's own begins so, whatever an agent calls itself.
const NAMED: &str = "● ";

/// What stands before an answer to a question, in place of [`NEXT`].
const ANSWER: &str = "Answer › ";

/// Shared by the chat and the terminal. Drawing and reading never hold the
/// view's lock over I/O, so an agent can finish even while its question is on
/// screen. ⚠ The chat itself draws only what has to be seen before a message
/// goes, and waits for the terminal to take that.
pub struct Interactive {
    pub(super) settle: Duration,
    view: Mutex<View>,
    /// Told each time there is something else to draw.
    changed: Condvar,
    painter: Option<Mutex<Painter>>,
}

/// The view, for as long as it is read or changed.
struct Held<'a> {
    view: MutexGuard<'a, View>,
    changed: &'a Condvar,
}

impl Deref for Held<'_> {
    type Target = View;

    fn deref(&self) -> &View {
        &self.view
    }
}

impl DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut View {
        &mut self.view
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if self.view.dirty {
            self.changed.notify_all();
        }
    }
}

/// What is being typed, on either side of the cursor.
#[derive(Default)]
struct Input {
    before: String,
    after: String,
}

impl Input {
    fn is_empty(&self) -> bool {
        self.before.is_empty() && self.after.is_empty()
    }

    /// All of it, which leaves nothing.
    fn take(&mut self) -> String {
        let after = std::mem::take(&mut self.after);
        std::mem::take(&mut self.before) + &after
    }

    /// Where the word before the cursor begins.
    fn word(&self) -> usize {
        let word = self.before.trim_end();
        let blank = word.char_indices().rfind(|(_, c)| c.is_whitespace());
        blank.map_or(0, |(at, c)| at + c.len_utf8())
    }

    fn back_to(&mut self, at: usize) {
        self.after.insert_str(0, &self.before[at..]);
        self.before.truncate(at);
    }

    fn on_to(&mut self, at: usize) {
        self.before.extend(self.after.drain(..at));
    }

    /// Moves the cursor, or deletes, as `key` has it.
    fn edit(&mut self, key: &Key) {
        match key {
            Key::Backspace => {
                self.before.pop();
            }
            Key::Delete if !self.after.is_empty() => {
                self.after.remove(0);
            }
            Key::Word => self.before.truncate(self.word()),
            Key::Rest => self.after.clear(),
            Key::Clear => *self = Self::default(),
            Key::Left => {
                let last = self.before.char_indices().next_back();
                self.back_to(last.map_or(0, |(at, _)| at));
            }
            Key::Right => self.on_to(self.after.chars().next().map_or(0, char::len_utf8)),
            Key::WordLeft => self.back_to(self.word()),
            Key::WordRight => {
                let word = self.after.trim_start();
                let blanks = self.after.len() - word.len();
                self.on_to(blanks + word.find(char::is_whitespace).unwrap_or(word.len()));
            }
            Key::Home => self.back_to(0),
            Key::End => self.on_to(self.after.len()),
            _ => {}
        }
    }
}

/// Where the person reads, scrolled back: the last row on the screen. ⚠ Held by
/// what it is in, not by how far the end is, which moves as an agent goes on.
#[derive(Clone, Copy)]
struct Place {
    block: usize,
    /// How many rows of that are seen or above, of how many it had.
    rows: usize,
    of: usize,
    width: usize,
}

/// One thing the transcript shows.
enum Entry {
    /// A message of the person's, and the id of the agent it went to.
    Asked { to: String, text: String },
    /// What an agent said: its id, where that is known, and its name.
    Said {
        by: String,
        name: String,
        text: String,
    },
    /// A tool call of the agent with that id.
    Called {
        by: String,
        rows: Vec<(String, Tone)>,
    },
    /// An agent that is here: its id, and what it is called.
    Here { by: String, name: String },
    /// Lines of this program's own.
    Own(Vec<(String, Tone)>),
}

/// Whose an entry is: each stands apart from what another's is.
#[derive(PartialEq, Eq)]
enum Whose<'a> {
    Person,
    Agent(&'a str),
    Own,
}

impl Entry {
    fn whose(&self) -> Whose<'_> {
        match self {
            Self::Asked { .. } => Whose::Person,
            Self::Said { by, name, .. } if by.is_empty() => Whose::Agent(name),
            Self::Said { by, .. } | Self::Called { by, .. } => Whose::Agent(by),
            Self::Here { .. } | Self::Own(_) => Whose::Own,
        }
    }

    /// Whether there is anything of it to show: a message can be taken back.
    fn is_shown(&self) -> bool {
        match self {
            Self::Said { text, .. } => !text.is_empty(),
            _ => true,
        }
    }
}

#[derive(Default)]
struct View {
    entries: Vec<Entry>,
    messages: HashMap<(Source, Option<String>), usize>,
    tools: HashMap<(Source, String), usize>,
    who: Who,
    /// The agent of the last turn, by its id and its name.
    agent: (String, String),
    status: Status,
    questions: Vec<Question>,
    confirmation: Option<Vec<(String, Tone)>>,
    takes: &'static str,
    selected: usize,
    page: usize,
    pages: usize,
    painted: Option<usize>,
    // The person may still be looking at a question that has just ended.
    displayed: Option<u64>,
    shown: Option<Instant>,
    /// Whether the last frame is the first to show the end of the question.
    fresh: bool,
    /// None where the person follows what comes.
    place: Option<Place>,
    /// How many rows back from there the next frame is, or on where negative.
    moved: isize,
    draft: Input,
    /// What was typed of a message as a question came: it answers nothing.
    kept: Option<Input>,
    /// The mode picked last that its agent is still to take: whose, and its id.
    picked: Option<(String, String)>,
    /// How many were picked that the chat has not come to.
    picks: usize,
    /// Whether there is next to no room for the chat beside a question, and
    /// whether the person looks at that in place of it.
    cramped: bool,
    above: bool,
    // A response stays attached to what was on screen at the first key.
    response: Input,
    answering: Option<u64>,
    hint: String,
    size: (usize, usize),
    /// How many rows the transcript had last.
    left: usize,
    dirty: bool,
}

struct Question {
    source: Source,
    request: Permission,
    body: Vec<(String, Tone)>,
}

/// What the chat is at: a sign, and the word for it.
#[derive(Clone, Copy, Default)]
enum Status {
    #[default]
    Starting,
    Ready,
    Working,
    Asks,
    Finished,
    Stopped,
    Refused,
    Ended,
    Failed,
}

impl Status {
    fn row(self) -> Row {
        let (paint, text) = match self {
            Self::Starting => (Paint::PLAIN, "○ Starting"),
            Self::Ready => (Paint::PLAIN, "○ Ready"),
            Self::Working => (Paint::BOLD, "● Working"),
            Self::Asks => (Paint::WARNS, "? Waiting for approval"),
            Self::Finished => (Paint::ADDED, "✓ Finished"),
            Self::Stopped => (Paint::PLAIN, "■ Stopped"),
            Self::Refused => (Paint::REMOVED, "✗ Refused"),
            Self::Ended => (Paint::PLAIN, "○ Ended"),
            Self::Failed => (Paint::REMOVED, "✗ Failed"),
        };
        Row::of(paint, text)
    }
}

impl Interactive {
    #[must_use]
    pub fn new(settle: Duration) -> Self {
        Self {
            settle,
            painter: None,
            changed: Condvar::new(),
            view: Mutex::new(View {
                dirty: true,
                ..View::default()
            }),
        }
    }

    /// Serialize terminal writes without holding the chat state during I/O.
    #[must_use]
    pub fn with_painter(
        mut self,
        draw: impl FnMut(&[Row]) -> io::Result<()> + Send + 'static,
    ) -> Self {
        self.painter = Some(Mutex::new(Box::new(draw)));
        self
    }

    pub fn paint(&self, columns: usize, rows: usize) -> io::Result<()> {
        if let Some(painter) = &self.painter {
            let mut draw = painter.lock().expect("terminal painter");
            if let Some(frame) = self.frame(columns, rows) {
                // ⚠ Keys are read meanwhile: nobody has seen the question before
                // the terminal has it.
                let mut view = self.view();
                let fresh = std::mem::take(&mut view.fresh);
                if fresh {
                    view.shown = None;
                }
                drop(view);
                draw(&frame)?;
                let mut view = self.view();
                let last = view.painted == Some(view.page) && view.page + 1 == view.pages;
                if fresh && last {
                    view.shown.get_or_insert_with(Instant::now);
                }
            }
        }
        Ok(())
    }

    /// Waits until there is something else to draw.
    pub fn changed(&self) {
        let view = self.view.lock().expect("interactive display");
        let wait = self.changed.wait_while(view, |view| !view.dirty);
        drop(wait.expect("interactive display"));
    }

    /// Has it drawn again, whether or not anything changed.
    pub fn wake(&self) {
        self.view().dirty = true;
    }

    /// Draws `notice` now, as part of the usual frame: the next scheduled
    /// repaint can come after the agent has already replied. One too long for
    /// the screen shows its end, and scrolling back shows the rest.
    pub(super) fn preview(&self, notice: &str) -> io::Result<()> {
        let Some(painter) = &self.painter else {
            self.note(&own(notice));
            return Ok(());
        };
        let mut draw = painter.lock().expect("terminal painter");
        let mut view = self.view();
        let (width, height) = view.size;
        view.follow();
        view.push(Entry::Own(own(notice)));
        view.dirty = false;
        let frame = view.frame(width, height);
        drop(view);
        draw(&frame)
    }

    fn view(&self) -> Held<'_> {
        Held {
            view: self.view.lock().expect("interactive display"),
            changed: &self.changed,
        }
    }

    /// Shows who is in the chat now.
    pub(super) fn stands(&self, who: Who) {
        let mut view = self.view();
        if matches!(view.status, Status::Starting) && who.next().is_some_and(|next| next.joined) {
            view.status = Status::Ready;
            view.dirty = true;
        }
        if view.who != who {
            view.who = who;
            view.dirty = true;
        }
    }

    /// The turn of the agent `id`, called `by`, on `message` begins.
    pub(super) fn begin(&self, id: &str, by: &str, message: &str) {
        let mut view = self.view();
        view.agent = (id.to_owned(), printable(by));
        view.status = Status::Working;
        view.push(Entry::Asked {
            to: id.to_owned(),
            text: lines(message),
        });
    }

    /// The agent `id` is here, `called` so.
    pub(super) fn joins(&self, id: &str, called: &str) {
        self.view().push(Entry::Here {
            by: id.to_owned(),
            name: printable(called),
        });
    }

    /// A message of before the chat was reopened, to the agent `id`.
    pub(super) fn asked_before(&self, id: &str, text: &str) {
        self.view().push(Entry::Asked {
            to: id.to_owned(),
            text: lines(text),
        });
    }

    /// What the agent `id`, which signed as `signed`, said before that.
    pub(super) fn said_before(&self, id: &str, signed: &str, text: &str) {
        self.view().push(Entry::Said {
            by: id.to_owned(),
            name: printable(signed),
            text: lines(text),
        });
    }

    /// What the question that stands takes as an answer.
    pub(super) fn takes(&self, answers: &'static str) {
        let mut view = self.view();
        view.takes = answers;
        // All that was typed is done.
        (view.picked, view.picks) = (None, 0);
        view.dirty = true;
    }

    /// The chat is done with a line that picks a mode.
    pub(super) fn took_mode(&self) {
        let mut view = self.view();
        view.picks = view.picks.saturating_sub(1);
        if view.picks == 0 && view.picked.take().is_some() {
            view.dirty = true;
        }
    }

    /// Shows `told`, lines of this program's own.
    pub(super) fn note(&self, told: &[(String, Tone)]) {
        let all = told.iter().flat_map(|(text, tone)| {
            let text = lines(text.trim_end_matches('\n'));
            let rows: Vec<_> = text
                .split('\n')
                .map(|row| (row.to_owned(), *tone))
                .collect();
            rows
        });
        let all: Vec<(String, Tone)> = all.collect();
        if all.iter().any(|(text, _)| !text.is_empty()) {
            self.view().push(Entry::Own(all));
        }
    }

    pub(super) fn confirm(&self, question: Option<&str>) {
        let mut view = self.view();
        if question.is_some() {
            if view.confirmation.is_none() {
                view.kept = Some(std::mem::take(&mut view.draft));
            }
            // What was begun to a request that is withdrawn answers nothing.
            if view.questions.is_empty() {
                view.response = Input::default();
                view.answering = None;
            }
        } else if let Some(kept) = view.kept.take().filter(|kept| !kept.is_empty()) {
            view.draft = kept;
        }
        view.confirmation = question.map(own);
        view.takes = "";
        view.focus();
        view.follow();
    }

    pub(super) fn say(&self, source: &Source, id: Option<&str>, by: &str, text: &str, whole: bool) {
        let mut view = self.view();
        let key = (source.clone(), id.map(str::to_owned));
        let more = lines(text);
        let last = view.entries.len().checked_sub(1);
        let row = view.messages.get(&key).copied();
        let held = row.and_then(|i| match view.entries.get_mut(i) {
            Some(Entry::Said { text, .. }) => Some((i, text)),
            _ => None,
        });
        match held {
            Some((_, text)) if whole => *text = more,
            Some((i, text)) if !text.is_empty() && (id.is_some() || Some(i) == last) => {
                text.push_str(&more);
            }
            _ if !more.is_empty() => {
                let i = view.push(Entry::Said {
                    by: source.agent.to_string(),
                    name: printable(by),
                    text: more,
                });
                view.messages.insert(key, i);
            }
            _ => {}
        }
        view.dirty = true;
    }

    pub(super) fn hear(&self, source: &Source, event: &AgentEvent, cwd: &Path) {
        let mut view = self.view();
        let by = view.name(&source.agent);
        match event {
            AgentEvent::ToolCall(tool) => {
                let key = (source.clone(), tool.call.id.clone());
                let row = Entry::Called {
                    by: source.agent.to_string(),
                    rows: tool_row(&tool.call, &by, cwd),
                };
                if !tool.begins
                    && let Some(&i) = view.tools.get(&key)
                {
                    view.entries[i] = row;
                } else {
                    let i = view.push(row);
                    view.tools.insert(key, i);
                }
            }
            AgentEvent::PermissionRequest(request) => {
                let item = Question {
                    source: source.clone(),
                    request: request.clone(),
                    body: question(request, &by),
                };
                if let Some(i) = view.find(source, &request.id) {
                    view.questions[i] = item;
                    if i == view.selected {
                        view.focus();
                        view.hint = "Question changed. Read it again.".into();
                    }
                } else {
                    view.questions.push(item);
                    if view.questions.len() == 1 {
                        view.focus();
                    }
                }
            }
            AgentEvent::PermissionEnded(end) => {
                let Some(i) = view.find(source, &end.id) else {
                    return;
                };
                view.questions.remove(i);
                // ⚠ The answer begun to it is none to the question behind it, which
                // has the keys again.
                if view.questions.is_empty() && view.confirmation.is_some() {
                    view.response = Input::default();
                    view.answering = None;
                }
                if i == view.selected {
                    view.selected = i.min(view.questions.len().saturating_sub(1));
                    view.focus();
                } else if i < view.selected {
                    view.selected -= 1;
                }
                let how = match &end.how {
                    Ending::Answered(option) => format!("answered · {}", on_one_line(&option.name)),
                    Ending::Withdrawn => "withdrawn".to_owned(),
                    Ending::Cancelled => "cancelled".to_owned(),
                };
                let id = on_one_line(&end.id.to_string());
                view.push(Entry::Own(own(&format!("Permission {id} · {how}"))));
            }
            AgentEvent::TurnEnded(result) => {
                view.status = match result {
                    Ok(Stop::EndTurn) => Status::Finished,
                    Ok(Stop::Cancelled) => Status::Stopped,
                    Ok(Stop::Refusal) => Status::Refused,
                    Ok(Stop::Unsaid) => Status::Ended,
                    Ok(_) => Status::Stopped,
                    Err(_) => Status::Failed,
                };
            }
            // The chat passes only public messages to say(). Its own
            // notices include background work, child agents and errors.
            _ => return,
        }
        view.dirty = true;
    }

    /// Updated rows, the one that is typed in among them. A question starts taking answers
    /// only once its last page has been displayed and had time to be read.
    pub fn frame(&self, columns: usize, rows: usize) -> Option<Vec<Row>> {
        let mut view = self.view();
        if view.size != (columns, rows) {
            view.size = (columns, rows);
            view.focus();
        } else if !view.dirty {
            return None;
        }
        view.dirty = false;
        Some(view.frame(columns, rows))
    }

    /// Submit a message or the response to the selected question.
    pub fn key(&self, key: Key, at: Instant) -> Option<Event> {
        let mut view = self.view();
        view.dirty = true;
        view.key(key, at, self.settle)
    }
}

impl View {
    fn push(&mut self, entry: Entry) -> usize {
        self.dirty = true;
        self.entries.push(entry);
        self.entries.len() - 1
    }

    /// What the agent `id` is called.
    fn name(&self, id: &str) -> String {
        match self.who.agent(id) {
            Some(agent) => agent.name.clone(),
            None if self.agent.0 == id => self.agent.1.clone(),
            None => printable(id),
        }
    }

    fn find(&self, source: &Source, id: &serde_json::Value) -> Option<usize> {
        self.questions
            .iter()
            .position(|q| q.source == *source && q.request.id == *id)
    }

    /// Back to the end of the transcript.
    fn follow(&mut self) {
        (self.place, self.moved) = (None, 0);
    }

    fn focus(&mut self) {
        self.page = 0;
        self.pages = 1;
        self.painted = None;
        self.shown = None;
        self.above = false;
        self.hint.clear();
        self.dirty = true;
    }

    fn key(&mut self, key: Key, at: Instant, settle: Duration) -> Option<Event> {
        if matches!(key, Key::Wide) {
            drawn_wide();
            return None;
        }
        if self.size.0 < 32 || self.size.1 < 8 {
            return None;
        }
        let open = !self.questions.is_empty();
        let answering = open || self.displayed.is_some() || self.answering.is_some();
        let height = self.left.max(1);
        match key {
            Key::Next if self.questions.len() > 1 => {
                self.selected = (self.selected + 1) % self.questions.len();
                self.response = Input::default();
                self.answering = None;
                self.focus();
            }
            // ⚠ A question may be about what the mode of its agent lets it do.
            Key::Mode if answering || self.confirmation.is_some() => {
                self.hint = "Answer the question first.".into();
            }
            // A line like any other, and taken in its turn: what is typed behind
            // it is meant for that mode. ⚠ It names what is shown as it is typed:
            // the agent can be in another by then.
            Key::Mode => {
                let Some(mode) = self.who.another_mode(self.picked.as_ref()) else {
                    self.hint = match self.who.next() {
                        Some(next) if next.reviews => "It reviews here: /reviewer off comes first.",
                        _ => "This agent offers no choice of mode.",
                    }
                    .into();
                    return None;
                };
                let (mode, id) = (mode.to_owned(), self.who.next()?.id.clone());
                let line = format!("/mode {mode} @{id}");
                self.picked = Some((id, mode));
                self.picks += 1;
                self.hint.clear();
                return Some(Event::Typed(line, at));
            }
            Key::PageUp if !open && self.cramped && self.page == 0 && !self.above => {
                self.above = true;
            }
            Key::PageDown if self.above && self.place.is_none() && self.moved == 0 => {
                self.above = false;
            }
            Key::PageUp | Key::PageDown if open || self.pages > 1 && !self.above => {
                if self.painted == Some(self.page) {
                    self.page = if matches!(key, Key::PageUp) {
                        self.page.saturating_sub(1)
                    } else {
                        (self.page + 1).min(self.pages - 1)
                    };
                    if self.painted != Some(self.page) {
                        self.shown = None;
                    }
                }
            }
            Key::PageUp => self.moved = self.moved.saturating_add_unsigned(height),
            Key::PageDown => self.moved = self.moved.saturating_sub_unsigned(height),
            Key::Up => self.moved = self.moved.saturating_add(1),
            Key::Down => self.moved = self.moved.saturating_sub(1),
            Key::Enter if answering => {
                let text = self.response.take();
                let revision = self.answering.take();
                if stops(&text) {
                    return Some(Event::Interrupt);
                }
                let Some(q) = self.questions.get(self.selected) else {
                    self.hint = "Question ended. Answer discarded.".into();
                    return None;
                };
                if Some(q.request.revision) != revision
                    || self.shown.is_none_or(|since| at < since + settle)
                {
                    self.hint = "Read the current question and answer again.".into();
                    return None;
                }
                if q.request.chosen(&text).is_none() {
                    self.hint = if q.request.danger.is_some() {
                        "Type yes in full to allow, or no to refuse."
                    } else {
                        "Pick one of the numbered choices."
                    }
                    .into();
                    return None;
                }
                return Some(q.request.reply(&q.source, text));
            }
            Key::Enter => {
                let typed = self.draft.take();
                // ⚠ A command answers nothing: none is dropped as an answer is that
                // came before its question was read.
                let answers = self.confirmation.is_some() && command(&typed).is_none();
                if answers && self.shown.is_none_or(|since| at < since + settle) {
                    self.hint = "Read the question and answer again.".into();
                    return None;
                }
                self.follow();
                self.hint.clear();
                return Some(Event::Typed(typed, at));
            }
            Key::Text(c) if !c.is_control() => {
                self.hint.clear();
                if answering {
                    if self.answering.is_none() {
                        self.answering = Some(if self.shown.is_some_and(|since| at >= since) {
                            self.displayed.unwrap_or_default()
                        } else {
                            0
                        });
                    }
                    self.response.before.push(c);
                } else {
                    self.draft.before.push(c);
                }
            }
            Key::Text(_) | Key::Next | Key::Wide => {}
            key => {
                let input = if answering {
                    &mut self.response
                } else {
                    &mut self.draft
                };
                input.edit(&key);
                if input.is_empty() {
                    self.answering = None;
                }
                self.hint.clear();
            }
        }
        None
    }

    fn frame(&mut self, width: usize, height: usize) -> Vec<Row> {
        if width < 32 || height < 8 {
            return vec![Row::of(Paint::PLAIN, "Resize terminal (32 x 8)")];
        }
        let wide = width - 1;
        let roomy = height >= ROOMY;
        // The header, the agents, the message box and the row below that; with
        // more room a blank row, and a line above the box and below it.
        let room = height - if roomy { 7 } else { 4 };
        let mut body = Vec::new();
        let mut hint = self.hint.clone();
        let mut answers = false;
        let status = match self.questions.is_empty() {
            true => self.status,
            false => Status::Asks,
        };
        let question = self.questions.get(self.selected);
        self.displayed = question.map(|q| q.request.revision);
        let prompt = question.map(|q| &q.body).or(self.confirmation.as_ref());
        self.cramped = false;
        let mut sign = match self.who.next() {
            Some(next) => Row::of(self.who.paint(&next.id).bold(), NEXT),
            None => Row::of(Paint::BOLD, NEXT),
        };
        if let Some(prompt) = prompt {
            let lines = asked(prompt, width);
            let per_page = room - 1 - usize::from(roomy);
            self.pages = lines.len().div_ceil(per_page).max(1);
            let first = self.page * per_page;
            let last = self.page + 1 == self.pages;
            self.painted = Some(self.page);
            if last {
                self.fresh |= self.shown.is_none();
                self.shown.get_or_insert_with(Instant::now);
            }
            sign = Row::of(Paint::WARNS, ANSWER);
            let mut heading = "Confirm".to_owned();
            if let Some(q) = question {
                let id = on_one_line(&q.request.id.to_string());
                let count = self.questions.len();
                let select = if count > 1 { "   Tab · next" } else { "" };
                heading = format!(
                    "Approval {}/{}{}   {} #{id}",
                    self.selected + 1,
                    count,
                    select,
                    self.name(&q.source.agent)
                );
                answers = true;
                if hint.is_empty() {
                    let takes = match q.request.danger {
                        Some(_) => "yes in full, or no",
                        None => "Number or yes/no",
                    };
                    hint = format!("{takes}   Enter · answer   Ctrl-C · stop");
                }
            }
            if question.is_none() && hint.is_empty() && !self.takes.is_empty() {
                hint = format!("{}   Enter · answer", self.takes);
            }
            if self.pages > 1 {
                heading = format!("Page {}/{}   {heading}", self.page + 1, self.pages);
                if !last {
                    hint = "PgDn · read the rest first".into();
                }
            }
            let lines = lines.into_iter().skip(first).take(per_page);
            let taken = 1 + usize::from(roomy) + lines.len();
            self.cramped = question.is_none() && room < taken + SEEN;
            if self.cramped && self.above {
                heading = "Confirm   PgDn · back to it".to_owned();
            } else if self.cramped && self.page == 0 {
                heading.push_str("   PgUp · the chat");
            }
            body.extend(roomy.then(Row::default));
            body.push(Row::of(Paint::WARNS, heading).cut(wide));
            body.extend(lines.filter(|_| !(self.cramped && self.above)));
        } else if self.answering.is_some() {
            hint = "Question ended. Enter discards the answer.".into();
            sign = Row::of(Paint::WARNS, ANSWER);
            answers = true;
        }
        let left = room - body.len();
        self.left = left;
        let transcript = self.transcript(width, left, roomy);
        let mut rows = vec![self.who.header(status.row(), wide), self.who.list(wide)];
        rows.extend(roomy.then(Row::default));
        let end = rows.len() + left;
        rows.extend(transcript);
        rows.resize(end, Row::default());
        rows.extend(body);
        let line = roomy.then(|| {
            Row::of(
                Paint::DIM,
                "─".repeat(wide / (1 + usize::from(is_drawn_wide()))),
            )
        });
        rows.extend(line.clone());
        // What was typed last is what is seen of a long line.
        let input = if answers { &self.response } else { &self.draft };
        let [before, after] = [&input.before, &input.after].map(|text| printable(text));
        let room = wide - sign.width() - 1;
        // Some of what is behind the cursor is seen wherever that is.
        let before = end_of(&before, room - widest(start_of(&after, room / 3)));
        let after = start_of(&after, room - widest(before));
        let typed = sign.with(Paint::PLAIN, before).typed();
        rows.push(typed.with(Paint::PLAIN, after));
        rows.extend(line);
        // The last are left out first.
        let keys = match self.place {
            Some(_) => ["PgDn · newer", "Enter · send", "Ctrl-C · stop or exit"],
            None => [
                "Enter · send",
                "PgUp/PgDn · scroll",
                "Ctrl-C · stop or exit",
            ],
        };
        rows.push(self.who.foot(&hint, self.picked.as_ref(), &keys, wide));
        rows
    }

    /// The rows of the transcript that `room` rows show, from where the person
    /// reads once that has moved as far as was asked for.
    fn transcript(&mut self, width: usize, room: usize, roomy: bool) -> Vec<Row> {
        let end = self.entries.len();
        let mut drawn = HashMap::new();
        let mut block = |at: usize| -> Rc<[Row]> {
            let rows = drawn.entry(at);
            Rc::clone(rows.or_insert_with(|| self.block(at, width, roomy).into()))
        };
        let (mut at, mut rows) = match self.place {
            None => (end, block(end).len()),
            Some(place) => {
                let of = block(place.block).len();
                // About where it was, in what now has more rows or fewer.
                let rows = match place.width == width {
                    true => place.rows,
                    false => (place.rows * of).div_ceil(place.of.max(1)),
                };
                (place.block, rows.min(of))
            }
        };
        let mut back = self.moved.max(0).unsigned_abs();
        while back >= rows && at > 0 {
            back -= rows;
            at -= 1;
            rows = block(at).len();
        }
        rows = rows.saturating_sub(back);
        // The rows above there, the last one first.
        let mut shown = Vec::with_capacity(room);
        let (mut above, mut left) = (at, rows);
        loop {
            shown.extend(block(above)[..left].iter().rev().cloned());
            if shown.len() >= room || above == 0 {
                break;
            }
            above -= 1;
            left = block(above).len();
        }
        shown.truncate(room);
        shown.reverse();
        // Further on: what was asked for, and what fills the screen.
        let mut on = self.moved.min(0).unsigned_abs() + room - shown.len();
        loop {
            let more = on.min(block(at).len() - rows);
            shown.extend_from_slice(&block(at)[rows..rows + more]);
            (rows, on) = (rows + more, on - more);
            if on == 0 || at == end {
                break;
            }
            (at, rows) = (at + 1, 0);
        }
        shown.drain(..shown.len().saturating_sub(room));
        let of = block(at).len();
        let newer = rows < of || self.entries[at..].iter().any(Entry::is_shown);
        self.moved = 0;
        self.place = newer.then_some(Place {
            block: at,
            rows,
            of,
            width,
        });
        shown
    }

    /// The rows of one thing in the transcript, a blank one above it where it
    /// stands apart. The first is what to begin with, until something is said;
    /// each entry is one behind that.
    fn block(&self, at: usize, width: usize, roomy: bool) -> Vec<Row> {
        let Some(at) = at.checked_sub(1) else {
            let said = |entry: &Entry| !matches!(entry, Entry::Own(_) | Entry::Here { .. });
            let begun = self.who.begun || self.entries.iter().any(said);
            if begun || self.who.next().is_none_or(|next| !next.joined) {
                return Vec::new();
            }
            let starters = self.who.starters().into_iter();
            let starters = starters.map(|(line, tone)| Row::of(tone.paint(&line), line));
            let apart = roomy && self.entries.iter().any(Entry::is_shown);
            let starters = starters.map(|row| row.cut(width - 1));
            return starters.chain(apart.then(Row::default)).collect();
        };
        let entry = &self.entries[at];
        if !entry.is_shown() {
            return Vec::new();
        }
        let before = self.entries[..at].iter().rfind(|entry| entry.is_shown());
        let whose = entry.whose();
        let goes_on = before.is_some_and(|before| before.whose() == whose);
        let apart = !goes_on || whose == Whose::Person;
        let blank = (roomy && apart && before.is_some()).then(Row::default);
        let rows = self.drawn(entry, apart, width);
        blank.into_iter().chain(rows).collect()
    }

    /// The rows of `entry`, under whose it is where it stands `apart`.
    fn drawn(&self, entry: &Entry, apart: bool, width: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        match entry {
            Entry::Asked { to, text } => {
                let mut heading = Row::of(Paint::BOLD, "You");
                if !to.is_empty() {
                    heading = heading
                        .with(Paint::PLAIN, " → ")
                        .with(self.who.paint(to).bold(), self.heading(to, "", width - 7));
                }
                rows.push(heading.cut(width - 1));
                let text = text.split('\n');
                let text = text.flat_map(|line| folded(&untabbed(line, None), width - 3));
                rows.extend(text.map(|row| Row::of(Paint::PLAIN, format!("  {row}"))));
            }
            Entry::Said { by, name, text } => {
                let paint = self.who.paint(by);
                if apart {
                    let heading = format!("{NAMED}{}", self.heading(by, name, width - 4));
                    rows.push(Row::of(paint.bold(), heading).cut(width - 1));
                }
                let text = text.trim_matches('\n').split('\n');
                let text = text.flat_map(|line| folded(&untabbed(line, None), width - 3));
                rows.extend(text.map(|row| Row::of(paint, BAR).with(Paint::PLAIN, row)));
            }
            Entry::Called { by, rows: called } => {
                let paint = self.who.paint(by);
                if apart {
                    let heading = format!("{NAMED}{}", self.heading(by, "", width - 4));
                    rows.push(Row::of(paint.bold(), heading).cut(width - 1));
                }
                for line in called {
                    // ⚠ A warning is none of its words, and has to look so.
                    if line.1 == Tone::Warns {
                        let own = (line.0.trim_start().to_owned(), line.1);
                        rows.extend(wrap(&[own], width));
                    } else {
                        let line = wrap(std::slice::from_ref(line), width - 3).into_iter();
                        rows.extend(line.map(|row| Row::of(paint, BAR).and(row)));
                    }
                }
            }
            Entry::Here { by, name } => {
                let heading = format!("{NAMED}{name}");
                rows.push(Row::of(self.who.paint(by).bold(), heading).cut(width - 1));
            }
            Entry::Own(told) => rows = wrap(told, width),
        }
        rows
    }

    /// The agent `id` as it is called above what it said, in `room` columns: as it
    /// `signed` that, where nobody else could be meant.
    fn heading(&self, id: &str, signed: &str, room: usize) -> String {
        let Some(agent) = self.who.agent(id) else {
            return if signed.is_empty() {
                self.name(id)
            } else {
                signed.to_owned()
            };
        };
        let whole = match signed {
            "" => agent.name.clone(),
            signed if agent.twin => format!("{signed} ({})", printable(&agent.id)),
            signed => signed.to_owned(),
        };
        match width(&whole) <= room {
            true => whole,
            false => self.who.called(agent, room),
        }
    }
}

/// `text`, this program's own word, a line each.
fn own(text: &str) -> Vec<(String, Tone)> {
    let text = lines(text.trim_end_matches('\n'));
    text.split('\n')
        .map(|line| (line.to_owned(), Tone::Own))
        .collect()
}

/// [`wrap`] for a question, each tab in it marked: that a blank is one can be all
/// that a change changes.
fn asked(text: &[(String, Tone)], width: usize) -> Vec<Row> {
    let rows = text.iter().flat_map(|(line, tone)| {
        let paint = tone.paint(line);
        let rows = line.split('\n');
        let rows = rows.flat_map(|line| folded_safely(&untabbed(line, Some('→')), width));
        rows.map(|row| Row::of(paint, row)).collect::<Vec<_>>()
    });
    rows.collect()
}

/// `text` in rows that a terminal `width` wide breaks nowhere.
fn wrap(text: &[(String, Tone)], width: usize) -> Vec<Row> {
    let rows = text.iter().flat_map(|(line, tone)| {
        let paint = tone.paint(line);
        let rows = line.split('\n');
        // As in the question about it.
        let mark = (*tone == Tone::Change).then_some('→');
        let rows = rows.flat_map(|line| folded(&untabbed(line, mark), width));
        let rows: Vec<Row> = rows.map(|row| Row::of(paint, row)).collect();
        rows
    });
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::super::who::Agent;
    use super::*;
    use crate::acp::event::{Danger, PermissionEnded};
    use serde_json::json;

    fn plain(rows: &[Row]) -> String {
        let rows: Vec<String> = rows.iter().map(ToString::to_string).collect();
        rows.join("\n")
    }

    fn source() -> Source {
        Source {
            thread: "thread".into(),
            agent: "agent".into(),
            session: "s".into(),
            turn: Some(1),
        }
    }

    fn ask(display: &Interactive, revision: u64, description: &str) {
        let mut request = Permission::read(
            json!(101),
            &json!({
                "description":description,
                "options":[{"optionId":"allow", "name":"Once","kind":"allow_once"},
                    {"optionId":"reject", "name":"Never","kind":"reject_once"}]
            }),
            None,
        );
        request.danger = Some(Danger {
            can: "delete files",
            folder: "/work".into(),
        });
        request.revision = revision;
        display.hear(
            &source(),
            &AgentEvent::PermissionRequest(request),
            Path::new("/"),
        );
    }

    fn enter(display: &Interactive, text: &str) -> Option<Event> {
        let at = Instant::now();
        for c in text.chars() {
            display.key(Key::Text(c), at);
        }
        display.key(Key::Enter, at)
    }

    #[test]
    fn a_mention_is_drawn_before_the_chat_can_go_on() {
        let (sent, received) = std::sync::mpsc::channel();
        let display = Interactive::new(Duration::ZERO).with_painter(move |rows| {
            sent.send(plain(rows)).unwrap();
            Ok(())
        });
        display.paint(80, 12).unwrap();
        received.try_recv().unwrap();
        display.note(&own(&"earlier\n".repeat(30)));
        display.key(Key::PageUp, Instant::now());
        display.preview("@notes.md is a file here").unwrap();
        assert!(
            received
                .try_recv()
                .unwrap()
                .contains("@notes.md is a file here")
        );

        let broken = Interactive::new(Duration::ZERO)
            .with_painter(|_| Err(io::ErrorKind::BrokenPipe.into()));
        broken.frame(80, 12);
        assert_eq!(
            broken
                .preview("@notes.md is a file here")
                .unwrap_err()
                .kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn a_notice_too_long_for_a_small_screen_is_drawn_once_and_kept() {
        let (sent, received) = std::sync::mpsc::channel();
        let display = Interactive::new(Duration::ZERO).with_painter(move |rows| {
            sent.send(rows.iter().map(ToString::to_string).collect::<Vec<_>>())
                .unwrap();
            Ok(())
        });
        display.paint(32, 8).unwrap();
        received.try_recv().unwrap();
        let mut notice = "(@other is the agent Other".to_owned();
        for n in 0..12 {
            notice.push_str(&format!("; @file{n} is a file here"));
        }
        notice.push(')');
        display.preview(&notice).unwrap();
        // One whole frame, with the place to type: its end is what fits.
        let frames: Vec<_> = received.try_iter().collect();
        assert_eq!(frames.len(), 1, "{frames:?}");
        let frame = &frames[0];
        assert_eq!(frame.len(), 8, "{frame:?}");
        assert!(frame[0].starts_with("Telmoni") && frame[6].starts_with('›'));
        assert!(frame[2..6].join("\n").contains("@file11"), "{frame:?}");
        assert!(!frame.join("\n").contains("@other"), "{frame:?}");
        // Nothing is drawn again until something changes, and the start of
        // the notice is still there to scroll back to.
        display.paint(32, 8).unwrap();
        assert!(received.try_recv().is_err());
        let mut seen = String::new();
        for _ in 0..6 {
            display.key(Key::PageUp, Instant::now());
            display.paint(32, 8).unwrap();
            seen.push_str(&received.try_iter().flatten().collect::<Vec<_>>().join("\n"));
        }
        assert!(seen.contains("(@other is the agent"), "{seen}");
    }

    #[test]
    fn every_page_must_be_shown_before_a_yes() {
        let display = Interactive::new(Duration::ZERO);
        ask(&display, 1, &"long description\n".repeat(15));
        let frame = || plain(&display.frame(62, 10).unwrap());
        assert!(frame().contains("Page 1/"));
        let next = || display.key(Key::PageDown, Instant::now());
        for _ in 0..20 {
            next();
        }
        assert!(frame().contains("Page 2/"));
        assert!(enter(&display, "yes").is_none());
        for _ in 0..20 {
            next();
            if frame().contains("only this once") {
                break;
            }
        }
        display.key(Key::PageUp, Instant::now());
        assert!(enter(&display, "yes").is_none());
        frame();
        next();
        frame();
        assert!(enter(&display, "1").is_none());
        assert!(matches!(enter(&display, "yes"), Some(Event::Answer(_))));
    }

    /// A yes that comes with the question is to nothing that was read. A command
    /// answers nothing: that it came so early loses none, and what it keeps from
    /// an agent is not sent all the same.
    #[test]
    fn a_command_is_taken_before_the_question_over_it_was_read() {
        let display = Interactive::new(Duration::from_secs(60));
        display.confirm(Some("? Send it to Two?"));
        let frame = || plain(&display.frame(90, 20).unwrap());
        assert!(frame().contains("? Send it to Two?"));
        for line in ["yes", "2", "go on"] {
            assert!(enter(&display, line).is_none(), "{line}");
            assert!(frame().contains("answer again"), "{line}");
        }
        let line = "/exclude 2 @two";
        assert!(matches!(enter(&display, line), Some(Event::Typed(typed, _)) if typed == line));
    }

    #[test]
    fn an_answer_in_progress_survives_neither_a_revision_nor_a_withdrawal() {
        let display = Interactive::new(Duration::ZERO);
        display.frame(90, 20);
        display.key(Key::Text('x'), Instant::now());
        ask(&display, 1, "one");
        let frame = || plain(&display.frame(90, 20).unwrap());
        assert!(frame().contains("one"));
        display.key(Key::Text('y'), Instant::now());
        ask(&display, 2, "two");
        assert!(frame().contains("Question changed"));
        assert!(enter(&display, "es").is_none());
        display.key(Key::Text('n'), Instant::now());
        display.hear(
            &source(),
            &AgentEvent::PermissionEnded(PermissionEnded {
                id: json!(101),
                how: Ending::Withdrawn,
            }),
            Path::new("/"),
        );
        assert!(!frame().contains("1) Once"));
        assert!(enter(&display, "o").is_none());
        assert!(matches!(enter(&display,""), Some(Event::Typed(draft, _)) if draft=="x"));
    }

    #[test]
    fn a_resize_can_never_hide_what_a_person_is_approving() {
        let display = Interactive::new(Duration::ZERO);
        display.frame(24, 7);
        assert!(enter(&display, "yes").is_none());
        display.confirm(Some("Undo these edits?"));
        display.note(&own(&"other output\n".repeat(30)));
        let frame = display.frame(80, 12).unwrap();
        assert!(
            frame
                .iter()
                .any(|row| row.to_string() == "Undo these edits?")
        );
        display.frame(18, 5);
        assert!(enter(&display, "yes").is_none());
        ask(&display, 1, "please");
        display.frame(80, 12);
        display.frame(30, 6);
        assert!(enter(&display, "yes").is_none());
    }

    /// ⚠ Who reads back keeps their place while an agent goes on, and in another
    /// width, until they come back to the end.
    #[test]
    fn the_place_read_stays_while_an_agent_goes_on() {
        let display = Interactive::new(Duration::ZERO);
        display.stands(two(true));
        display.frame(60, 20);
        display.begin("agent", "Ada", "go");
        let say = |text: &str| display.say(&source(), None, "Ada", text, false);
        for n in 0..60 {
            say(&format!("line {n};\n"));
        }
        let frame = || {
            display.wake();
            plain(&display.frame(60, 20).unwrap())
        };
        assert!(frame().contains("line 59;"));
        for key in [Key::PageUp, Key::Up, Key::Up, Key::Down] {
            display.key(key, Instant::now());
        }
        let back = frame();
        // A page of 13 and one row more.
        assert!(back.contains("line 45;") && !back.contains("line 46;"));
        assert!(back.contains("PgDn · newer"), "{back}");
        let chat = |frame: &str| {
            frame
                .lines()
                .skip(3)
                .take(13)
                .collect::<Vec<_>>()
                .join("\n")
        };
        say("line 60;\n");
        let mut other = source();
        other.agent = "other".into();
        display.say(&other, None, "Other", &"more\n".repeat(30), false);
        display.note(&own("(told)"));
        display.begin("agent", "Ada", "one that waited");
        assert_eq!(chat(&frame()), chat(&back));

        // Narrower, each of these lines still has a row: the same is at the end.
        let narrow = plain(&display.frame(40, 20).unwrap());
        assert_eq!(chat(&narrow), chat(&back));
        frame();
        for _ in 0..20 {
            display.key(Key::PageDown, Instant::now());
        }
        let end = frame();
        assert!(end.contains("  one that waited") && !end.contains("newer"));
        say("the last");
        assert!(frame().contains("the last"));
        // The start of it all is as far as it goes, the screen still full.
        for _ in 0..99 {
            display.key(Key::PageUp, Instant::now());
        }
        let first = frame();
        assert!(chat(&first).starts_with("You → Ada\n  go\n") && first.contains("line 8;"));
        display.key(Key::PageDown, Instant::now());
        assert!(frame().contains("line 21;"));
        // What is sent is looked at.
        enter(&display, "next");
        assert!(frame().contains("the last"));
    }

    /// Where a line wraps to more rows the place is found again in it.
    #[test]
    fn a_narrower_window_shows_about_what_was_read() {
        let display = Interactive::new(Duration::ZERO);
        display.stands(two(true));
        display.frame(100, 20);
        let text: Vec<String> = (0..400).map(|n| format!("word{n}")).collect();
        display.say(&source(), None, "Ada", &text.join(" "), false);
        display.frame(100, 20);
        for _ in 0..2 {
            display.key(Key::PageUp, Instant::now());
        }
        let words = |frame: Vec<Row>| -> Vec<u32> {
            let frame = plain(&frame);
            let words = frame.split(|c: char| !c.is_alphanumeric());
            let words = words.filter_map(|word| word.strip_prefix("word")?.parse().ok());
            words.collect()
        };
        let wide = words(display.frame(100, 20).unwrap());
        let narrow = words(display.frame(45, 20).unwrap());
        let (last, now) = (wide.last().unwrap(), narrow.last().unwrap());
        assert!(last.abs_diff(*now) < 12, "{last} {now}");
    }

    /// The cursor can be anywhere in what is typed, and the letters around it are
    /// on the screen wherever that is.
    #[test]
    fn what_is_typed_can_be_changed_anywhere() {
        let display = Interactive::new(Duration::ZERO);
        display.stands(two(true));
        let typed = || {
            display.wake();
            let rows = display.frame(40, 20).unwrap();
            let row = rows.into_iter().find(Row::is_typed).unwrap();
            assert!(row.width() < 40, "{row}");
            row.drawn(false).replace("\u{1b}7", "|")
        };
        let press = |keys: Vec<Key>| {
            for key in keys {
                assert!(display.key(key, Instant::now()).is_none());
            }
        };
        typed();
        press("fix the café bug".chars().map(Key::Text).collect());
        press(vec![Key::WordLeft, Key::WordLeft, Key::Right]);
        assert_eq!(typed(), "› fix the c|afé bug");
        press(vec![Key::WordRight, Key::Backspace, Key::Text('e')]);
        assert_eq!(typed(), "› fix the cafe| bug");
        press(vec![Key::Word, Key::Delete, Key::Home, Key::Left]);
        assert_eq!(typed(), "› |fix the bug");
        press(vec![Key::WordRight, Key::Rest, Key::Delete, Key::Right]);
        assert_eq!(typed(), "› fix|");
        press(" it all".chars().map(Key::Text).collect());
        press(vec![Key::Left, Key::Left, Key::Left, Key::Left]);
        // Enter sends all of it, wherever the cursor is.
        let sent = display.key(Key::Enter, Instant::now());
        assert!(matches!(sent, Some(Event::Typed(line, _)) if line == "fix it all"));
        assert_eq!(typed(), "› |");

        press(
            (0..200)
                .map(|n| Key::Text(if n % 2 == 0 { 'é' } else { '你' }))
                .collect(),
        );
        for _ in 0..3 {
            press(vec![Key::Left]);
        }
        assert!(typed().ends_with("é你é|你é你"), "{}", typed());
        press(vec![Key::Home]);
        assert!(typed().starts_with("› |é你"));
        press(vec![Key::Clear]);
        assert_eq!(typed(), "› |");
    }

    /// The terminal is told of a change as it comes, and sleeps until then.
    #[test]
    fn a_change_is_drawn_without_waiting_for_a_clock() {
        let display = Interactive::new(Duration::ZERO);
        display.frame(80, 20);
        std::thread::scope(|scope| {
            let (drawn, draws) = std::sync::mpsc::channel();
            let display = &display;
            scope.spawn(move || {
                display.changed();
                drawn.send(plain(&display.frame(80, 20).unwrap())).unwrap();
            });
            assert!(draws.recv_timeout(Duration::from_millis(50)).is_err());
            display.say(&source(), None, "Ada", "here", false);
            let shown = draws.recv_timeout(Duration::from_secs(20)).unwrap();
            assert!(shown.contains("here"), "{shown}");
        });
    }

    /// ⚠ The question is read from when the terminal has it, however long that
    /// takes: no key from before then answers it.
    #[test]
    fn a_question_still_being_drawn_takes_no_answer() {
        use std::sync::Arc;
        let (begun, begins) = std::sync::mpsc::channel();
        let (goes_on, waits) = std::sync::mpsc::channel::<()>();
        let display = Interactive::new(Duration::ZERO).with_painter(move |_| {
            begun.send(()).unwrap();
            let _ = waits.recv();
            Ok(())
        });
        let display = Arc::new(display);
        ask(&display, 1, "one");
        let drawing = Arc::clone(&display);
        let drawing = std::thread::spawn(move || drawing.paint(80, 20).unwrap());
        begins.recv().unwrap();
        assert!(enter(&display, "yes").is_none());
        drop(goes_on);
        drawing.join().unwrap();
        assert!(matches!(enter(&display, "yes"), Some(Event::Answer(_))));
    }

    /// Two agents, the message going to the second.
    fn two(begun: bool) -> Who {
        let agent = |id: &str, name: &str| Agent {
            id: id.into(),
            name: name.into(),
            reached: id.into(),
            joined: true,
            mode: Some((Some(0), "Ask first".into())),
            modes: [("ask", "Ask first"), ("plan", "Plan"), ("auto", "Auto")]
                .map(|(id, name)| (id.into(), name.into()))
                .into(),
            colour: usize::from(id == "agent"),
            ..Agent::default()
        };
        Who {
            folder: "~/work".into(),
            agents: vec![agent("other", "Other"), agent("agent", "Ada")],
            gone: Vec::new(),
            next: 1,
            begun,
        }
    }

    /// Each agent's words and work stand behind a bar in its colour, under its
    /// name, which its message box has too. ⚠ What this program says has none,
    /// whatever an agent writes.
    #[test]
    fn what_an_agent_says_cannot_pass_for_this_programs_word() {
        let display = Interactive::new(Duration::ZERO);
        display.stands(two(true));
        display.begin("agent", "Ada", "go\non");
        let forged = "(now Other)\n? $ ls\n  1) Allow\nAnswer › yes";
        display.say(&source(), None, "Ada", "one\n", false);
        display.say(&source(), None, "Ada", forged, false);
        display.note(&own("(now Other)"));
        let mut other = source();
        other.agent = "other".into();
        display.say(&other, None, "Other", "\n\ntwo", false);
        let rows = display.frame(60, 24).unwrap();
        assert_eq!(
            plain(&rows[3..18]),
            "You → Ada\n  go\n  on\n\n● Ada\n│ one\n│ (now Other)\n│ ? $ ls\n│   1) Allow\n\
             │ Answer › yes\n\n(now Other)\n\n● Other\n│ two"
        );
        let (ada, other) = (Paint::agent(1), Paint::agent(0));
        assert_ne!(ada, other);
        let named = |paint: Paint, name: &str| Row::of(paint.bold(), name);
        assert_eq!(rows[7], named(ada, "● Ada"));
        assert_eq!(rows[16], named(other, "● Other"));
        for row in &rows[8..13] {
            assert!(row.drawn(true).starts_with(&Row::of(ada, BAR).drawn(true)));
        }
        assert!(
            rows[17]
                .drawn(true)
                .starts_with(&Row::of(other, BAR).drawn(true))
        );
        assert_eq!(rows[14], Row::of(Paint::BOLD, "(now Other)"));
        assert_eq!(rows[21], named(ada, "› ").typed());
    }

    /// The message box stands between two lines where there is room for them, and
    /// the row that is typed in is the one that says so.
    #[test]
    fn the_message_box_stands_between_two_lines() {
        for (height, roomy) in [(8, false), (13, false), (14, true), (40, true)] {
            let display = Interactive::new(Duration::ZERO);
            display.stands(two(false));
            display.frame(60, height);
            display.key(Key::Text('x'), Instant::now());
            let rows = display.frame(60, height).unwrap();
            assert_eq!(rows.len(), height);
            let typed: Vec<usize> = (0..height).filter(|&at| rows[at].is_typed()).collect();
            let at = height - if roomy { 3 } else { 2 };
            assert_eq!(typed, [at]);
            assert_eq!(rows[at].to_string(), "› x");
            let line = Row::of(Paint::DIM, "─".repeat(59));
            let lines = rows.iter().filter(|row| **row == line).count();
            assert_eq!(lines, if roomy { 2 } else { 0 });
            if roomy {
                assert_eq!([&rows[at - 1], &rows[at + 1]], [&line, &line]);
            }
            assert!(rows[height - 1].to_string().starts_with("Ask first"));
            assert!(rows[height - 1].to_string().ends_with("  Ada"));
        }
    }

    /// What to begin with is shown until anything is said, and never once the
    /// chat has something in it.
    #[test]
    fn an_empty_chat_shows_what_to_begin_with() {
        let heading = "Type a message and press Enter, or start with:";
        let display = Interactive::new(Duration::ZERO);
        let frame = || plain(&display.frame(70, 30).unwrap());
        // Not before there is anybody to take one.
        assert!(!frame().contains(heading));
        display.stands(two(false));
        display.joins("agent", "Ada 1.0");
        let shown = frame();
        for start in [
            heading,
            "  /model ",
            "  /mode ",
            "  @other <message> ",
            "  /help ",
        ] {
            assert!(shown.contains(start), "{start}: {shown}");
        }
        assert!(shown.find("/help") < shown.find("Ada 1.0"));
        display.begin("agent", "Ada", "go");
        assert!(!frame().contains(heading));
        let reopened = Interactive::new(Duration::ZERO);
        reopened.stands(two(true));
        assert!(!plain(&reopened.frame(70, 30).unwrap()).contains(heading));
    }

    /// Shift+Tab asks for the next mode as a line would, and leaves what is being
    /// typed. ⚠ While a question stands it does nothing: that was asked in the
    /// mode there is.
    #[test]
    fn the_mode_changes_with_a_key_but_not_under_a_question() {
        let display = Interactive::new(Duration::ZERO);
        display.stands(two(true));
        let frame = || plain(&display.frame(80, 20).unwrap());
        frame();
        display.key(Key::Text('x'), Instant::now());
        let picks = || match display.key(Key::Mode, Instant::now()) {
            Some(Event::Typed(line, _)) => line,
            _ => String::new(),
        };
        // By its id and its agent's, each time the one behind the one before.
        assert_eq!(picks(), "/mode plan @agent");
        assert!(frame().contains("\n› x\n"));
        assert_eq!(picks(), "/mode auto @agent");
        let shown = frame();
        assert!(shown.contains("\nAsk first → Auto   Shift+Tab"), "{shown}");
        // One of the two is taken, then the other.
        display.took_mode();
        assert!(display.frame(80, 20).is_none());
        display.took_mode();
        assert!(frame().contains("\nAsk first   Shift+Tab"));
        display.confirm(Some("Send it?"));
        display.takes("yes or no");
        let shown = frame();
        assert!(shown.contains("\n\nConfirm\nSend it?\n"), "{shown}");
        assert!(shown.contains("\nyes or no   Enter · answer  "), "{shown}");
        assert_eq!(picks(), "");
        // What was typed before the question is none of its answer.
        let shown = frame();
        assert!(shown.contains("Answer the question first.") && shown.contains("\nAnswer › \n"));
        let answer = enter(&display, "yes");
        assert!(matches!(answer, Some(Event::Typed(line, _)) if line == "yes"));
        display.confirm(None);
        assert!(frame().contains("\n› x\n"));
        ask(&display, 1, "one");
        frame();
        assert_eq!(picks(), "");
        assert!(frame().contains("\nAnswer › \n"));
    }

    /// An answer begun to a request that is withdrawn is none to the question
    /// behind it, and holds up none.
    #[test]
    fn the_question_behind_one_that_is_withdrawn_has_the_keys() {
        // There as the request comes, or asked once that is gone.
        for before in [true, false] {
            let display = Interactive::new(Duration::ZERO);
            display.stands(two(true));
            let stands = || display.confirm(Some("? Still going. wait or stop"));
            if before {
                stands();
            }
            ask(&display, 1, "one");
            display.frame(80, 30);
            display.key(Key::Text('n'), Instant::now());
            let ended = AgentEvent::PermissionEnded(PermissionEnded {
                id: json!(101),
                how: Ending::Withdrawn,
            });
            display.hear(&source(), &ended, Path::new("/"));
            if !before {
                stands();
            }
            let shown = plain(&display.frame(80, 30).unwrap());
            assert!(shown.contains("\nAnswer › \n"), "{shown}");
            let answer = enter(&display, "stop");
            assert!(matches!(answer, Some(Event::Typed(line, _)) if line == "stop"));
        }
    }

    /// What a question is about can be read in any room before it is answered,
    /// and the question come back to.
    #[test]
    fn what_a_question_is_about_can_be_seen_in_any_room() {
        for (width, height) in [(32, 8), (40, 13), (40, 14), (60, 16), (100, 30)] {
            let display = Interactive::new(Duration::ZERO);
            display.stands(two(true));
            let about: Vec<String> = (0..20).map(|n| format!("about {n};")).collect();
            display.note(&own(&about.join("\n")));
            display.confirm(Some(
                "? Send it to Ada? yes sends it with your message; edit lets you change it \
                 first; no sends nothing, and Other stays",
            ));
            let frame = || plain(&display.frame(width, height).unwrap());
            let first = frame();
            let mut seen = first.clone();
            assert!(first.contains("Send it to Ada?"), "{first}");
            for _ in 0..40 {
                display.key(Key::PageUp, Instant::now());
                seen.push_str(&frame());
            }
            for line in &about {
                assert!(seen.contains(line), "{width}x{height} lacks {line}: {seen}");
            }
            for _ in 0..40 {
                display.key(Key::PageDown, Instant::now());
                frame();
            }
            display.key(Key::Text('y'), Instant::now());
            let last = frame();
            assert!(
                last.contains("stays") && last.contains("Answer › y"),
                "{last}"
            );
        }
    }

    /// ⚠ A tab is drawn as the blanks it stands for: a terminal would count from
    /// the left edge, and bring what is behind it there.
    #[test]
    fn a_tab_brings_no_word_of_an_agent_to_the_edge() {
        let display = Interactive::new(Duration::ZERO);
        display.stands(two(true));
        display.begin("agent", "Ada", "a\tb");
        for blanks in 0..9 {
            let text = format!("{}\t12345678901234567890 You\n", "x".repeat(blanks));
            display.say(&source(), None, "Ada", &text, false);
        }
        let rows = display.frame(40, 40).unwrap();
        assert!(!plain(&rows).contains('\t'));
        let from = rows
            .iter()
            .position(|row| row.to_string() == "● Ada")
            .unwrap();
        let said = rows[from + 1..]
            .iter()
            .take_while(|row| !row.to_string().is_empty());
        for row in said {
            assert!(row.to_string().starts_with(BAR), "{row}");
            assert!(row.width() <= 40, "{row}");
        }
    }

    /// Two that call themselves the same are told apart above their words too.
    #[test]
    fn a_name_that_two_have_is_told_with_its_id() {
        let display = Interactive::new(Duration::ZERO);
        let mut who = two(true);
        for agent in &mut who.agents {
            agent.name = format!("Ada ({})", agent.id);
            agent.twin = true;
        }
        display.stands(who);
        display.say(&source(), None, "Ada", "hi", false);
        let shown = plain(&display.frame(60, 20).unwrap());
        assert!(shown.contains("\n● Ada (agent)\n│ hi\n"), "{shown}");
        let mut who = two(true);
        for agent in &mut who.agents {
            agent.name = format!("A Long Name For A Coding Agent ({})", agent.id);
            agent.twin = true;
        }
        // One that is none of the person's any more, too.
        who.gone = vec![who.agents.remove(0)];
        who.next = 0;
        display.stands(who);
        display.said_before("other", "A Long Name For A Coding Agent", "ho");
        let shown = plain(&display.frame(32, 20).unwrap());
        assert!(shown.contains("\n● Ada (agent)\n│ hi\n"), "{shown}");
        assert!(shown.contains("\n● other\n│ ho\n"), "{shown}");
    }

    /// ⚠ What is agreed to is all there, in a terminal that draws any letter twice
    /// as wide too, and a tab can be told from the blanks it looks like.
    #[test]
    fn nothing_of_what_is_agreed_to_is_off_the_screen() {
        let display = Interactive::new(Duration::ZERO);
        display.stands(two(true));
        ask(
            &display,
            1,
            "rm -rf Документы/Проекты/Архив \tbuild\n  build",
        );
        let mut seen = String::new();
        for _ in 0..9 {
            let Some(rows) = display.frame(40, 20) else {
                break;
            };
            for row in &rows {
                let text = row.to_string();
                let wide = text.chars().filter(|c| !c.is_ascii()).count();
                if text.contains(|c: char| ('\u{400}'..'\u{500}').contains(&c)) {
                    assert!(text.chars().count() + wide <= 40, "{text}");
                }
                seen.push_str(text.trim().trim_end_matches('\\'));
            }
            display.key(Key::PageDown, Instant::now());
        }
        assert!(seen.contains("Документы/Проекты/Архив"), "{seen}");
        assert!(seen.contains("→"), "{seen}");
    }

    /// Where there is no mode to pick, nothing is sent that another agent could
    /// take.
    #[test]
    fn no_mode_is_asked_for_where_none_is_offered() {
        let display = Interactive::new(Duration::ZERO);
        let mut who = two(true);
        (who.agents[1].mode, who.agents[1].modes) = (None, Vec::new());
        display.stands(who);
        display.frame(80, 20);
        assert!(display.key(Key::Mode, Instant::now()).is_none());
        let shown = plain(&display.frame(80, 20).unwrap());
        assert!(
            shown.contains("This agent offers no choice of mode."),
            "{shown}"
        );
    }

    /// Nothing can hold up what an agent does without asking, here either: its
    /// row says that it did not, once it is done.
    #[test]
    fn what_destroys_work_unasked_is_said_in_its_row() {
        use crate::acp::Protocol;
        let display = Interactive::new(Duration::ZERO);
        display.begin("agent", "Fake", "go");
        let mut session = Protocol::V1.session("s");
        session.turn(1);
        let mut tells = |status: &str| {
            let update = json!({ "sessionUpdate": "tool_call", "toolCallId": "t",
                "title": "Terminal", "kind": "execute", "status": status,
                "rawInput": { "command": "rm -rf build" } });
            let params = json!({ "sessionId": "s", "update": update });
            for happened in session.heard(&params) {
                display.hear(&source(), &happened.event, Path::new("/"));
            }
            plain(&display.frame(100, 12).unwrap())
        };
        assert!(!tells("in_progress").contains("did not ask"));
        let frame = tells("completed");
        for said in [
            "$ rm -rf build",
            "did not ask before that: it can delete files)",
        ] {
            assert_eq!(frame.matches(said).count(), 1, "{frame}");
        }
    }

    #[test]
    fn a_question_withdrawn_between_frames_still_owns_the_keys_typed_under_it() {
        let display = Interactive::new(Duration::ZERO);
        ask(&display, 1, "one");
        display.frame(90, 20);
        display.hear(
            &source(),
            &AgentEvent::PermissionEnded(PermissionEnded {
                id: json!(101),
                how: Ending::Withdrawn,
            }),
            Path::new("/"),
        );
        assert!(enter(&display, "yes").is_none());
        let frame = plain(&display.frame(90, 20).unwrap());
        assert!(frame.contains("Answer discarded"));
        assert!(matches!(enter(&display, "next"), Some(Event::Typed(text, _)) if text=="next"));
    }

    #[test]
    fn replacement_and_removal_affect_only_the_named_message_of_that_source() {
        let display = Interactive::new(Duration::ZERO);
        let mut other = source();
        other.session = "different".into();
        let id = String::from("used twice");
        display.say(&source(), Some(&id), "Ada", "original", false);
        display.say(&other, Some(&id), "Ben", "second", false);
        display.say(&source(), Some(&id), "Ada", "corrected\u{1b}[2J", true);
        let frame = plain(&display.frame(80, 15).unwrap());
        assert!(!frame.contains("original") && !frame.contains('\u{1b}'));
        assert!(frame.contains("corrected") && frame.contains("second"));
        display.say(&source(), Some(&id), "Ada", "", true);
        let frame = plain(&display.frame(80, 15).unwrap());
        assert!(!frame.contains("corrected") && frame.contains("second"));
    }
}
