//! The interactive screen: what it knows of the chat, and how a frame is put
//! together. Nothing here but `terminal` touches a terminal. Questions have their own area: text from an
//! agent cannot move a question off the screen or supply one of its answers.

mod bars;
mod input;
mod keys;
mod look;
mod question;
mod replies;
pub mod terminal;
mod transcript;

pub(crate) use bars::{Agent, Who};
pub use keys::Key;
pub use look::Row;
pub(crate) use look::Tone;
pub(crate) use replies::Reply;

use std::collections::HashMap;
use std::io;
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bars::NEXT;
use input::Input;
use look::Paint;
use question::{Question, asked};
use transcript::{Entry, Place};

use crate::acp::event::{AgentEvent, Source, Stop};
use crate::chat::{Event, command, lines, tool_row};
use crate::text::{drawn_wide, end_of, is_drawn_wide, on_one_line, printable, start_of, widest};

type Painter = Box<dyn FnMut(&[Row]) -> io::Result<()> + Send>;

/// From how many rows on there is room for blank rows, and for the lines around
/// the message box.
const ROOMY: usize = 14;

/// Leave room for the header, roster, input and footer, plus three separator
/// rows on taller screens.
fn body_height(height: usize) -> usize {
    height - if height >= ROOMY { 7 } else { 4 }
}

/// How many rows of the chat are to be seen with a question about it: with less,
/// scrolling back takes the room of the question for a while.
const SEEN: usize = 3;

/// What stands before an answer to a question, in place of [`NEXT`].
const ANSWER: &str = "Answer › ";

/// Shared by the chat and the terminal. Drawing and reading never hold the
/// view's lock over I/O, so an agent can finish even while its question is on
/// screen. ⚠ The chat itself draws only what has to be seen before a message
/// goes, and waits for the terminal to take that.
pub struct Interactive {
    pub(crate) settle: Duration,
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

#[derive(Default)]
struct View {
    entries: Vec<Entry>,
    replies: replies::Replies,
    /// After leaving the reader, ignore keys read before chat was drawn.
    chat_since: Option<Instant>,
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
    /// The last question may still be visible until the next chat paint.
    question_visible: bool,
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
                chat_since: Some(Instant::now()),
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
            let mut view = self.view();
            if let Some(frame) = view.updated(columns, rows) {
                self.draw(view, &mut draw, &frame)?;
            }
        }
        Ok(())
    }

    /// Keys can arrive during I/O. Only a completed frame gives the chat
    /// its keys back or starts the time to read a question.
    fn draw(&self, mut view: Held<'_>, draw: &mut Painter, frame: &[Row]) -> io::Result<()> {
        let returned = view.chat_since.is_none() && frame.iter().any(Row::is_typed);
        let question = view.confirmation.is_some() || !view.questions.is_empty();
        let fresh = std::mem::take(&mut view.fresh);
        if fresh {
            view.shown = None;
        }
        drop(view);
        draw(frame)?;
        let mut view = self.view();
        view.question_visible = question;
        if returned {
            view.chat_since = Some(Instant::now());
        }
        let last = view.painted == Some(view.page) && view.page + 1 == view.pages;
        if fresh && last {
            view.shown.get_or_insert_with(Instant::now);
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
    pub(crate) fn preview(&self, notice: &str) -> io::Result<()> {
        let draw = self
            .painter
            .as_ref()
            .map(|painter| painter.lock().expect("terminal painter"));
        let mut view = self.view();
        view.pause_reader();
        view.follow();
        view.push(Entry::Own(own(notice)));
        let Some(mut draw) = draw else { return Ok(()) };
        let (width, height) = view.size;
        view.dirty = false;
        let frame = view.frame(width, height);
        self.draw(view, &mut draw, &frame)
    }

    fn view(&self) -> Held<'_> {
        Held {
            view: self.view.lock().expect("interactive display"),
            changed: &self.changed,
        }
    }

    /// Shows who is in the chat now.
    pub(crate) fn stands(&self, who: Who) {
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
    pub(crate) fn begin(&self, id: &str, by: &str, message: &str) {
        let mut view = self.view();
        view.agent = (id.to_owned(), printable(by));
        view.status = Status::Working;
        view.push(Entry::Asked {
            to: id.to_owned(),
            text: lines(message),
        });
    }

    /// The agent `id` is here, `called` so.
    pub(crate) fn joins(&self, id: &str, called: &str) {
        self.view().push(Entry::Here {
            by: id.to_owned(),
            name: printable(called),
        });
    }

    /// A message of before the chat was reopened, to the agent `id`.
    pub(crate) fn asked_before(&self, id: &str, text: &str) {
        self.view().push(Entry::Asked {
            to: id.to_owned(),
            text: lines(text),
        });
    }

    /// What the agent `id`, which signed as `signed`, said before that.
    pub(crate) fn said_before(&self, id: &str, signed: &str, text: &str) {
        self.view().push(Entry::Said {
            by: id.to_owned(),
            name: printable(signed),
            text: lines(text),
        });
    }

    /// What the question that stands takes as an answer.
    pub(crate) fn takes(&self, answers: &'static str) {
        let mut view = self.view();
        view.takes = answers;
        // All that was typed is done.
        (view.picked, view.picks) = (None, 0);
        view.dirty = true;
    }

    /// The chat is done with a line that picks a mode.
    pub(crate) fn took_mode(&self) {
        let mut view = self.view();
        view.picks = view.picks.saturating_sub(1);
        if view.picks == 0 && view.picked.take().is_some() {
            view.dirty = true;
        }
    }

    /// Shows `told`, lines of this program's own.
    pub(crate) fn note(&self, told: &[(String, Tone)]) {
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

    pub(crate) fn confirm(&self, question: Option<&str>) {
        let mut view = self.view();
        if question.is_some() {
            view.pause_reader();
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

    pub(crate) fn say(&self, source: &Source, id: Option<&str>, by: &str, text: &str, whole: bool) {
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

    pub(crate) fn hear(&self, source: &Source, event: &AgentEvent, cwd: &Path) {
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
            AgentEvent::PermissionRequest(request) => view.asks(source, request, &by),
            AgentEvent::PermissionEnded(end) => view.ended(source, end),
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
        let frame = view.updated(columns, rows)?;
        if self.painter.is_none() && frame.iter().any(Row::is_typed) {
            view.question_visible = view.confirmation.is_some() || !view.questions.is_empty();
            view.chat_since.get_or_insert_with(Instant::now);
        }
        Some(frame)
    }

    /// Submit a message or the response to the selected question.
    pub fn key(&self, key: Key, at: Instant) -> Option<Event> {
        let mut view = self.view();
        view.dirty = true;
        view.key(key, at, self.settle)
    }
}

impl View {
    fn updated(&mut self, columns: usize, rows: usize) -> Option<Vec<Row>> {
        if self.size != (columns, rows) {
            self.size = (columns, rows);
            self.focus();
        } else if !self.dirty {
            return None;
        }
        self.dirty = false;
        Some(self.frame(columns, rows))
    }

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

    /// Back to the end of the transcript.
    fn follow(&mut self) {
        (self.place, self.moved) = (None, 0);
    }

    fn key(&mut self, key: Key, at: Instant, settle: Duration) -> Option<Event> {
        if matches!(key, Key::Wide) {
            drawn_wide();
            return None;
        }
        if self.size.0 < 32 || self.size.1 < 8 {
            return None;
        }
        if self.chat_since.is_none_or(|since| at < since) {
            return None;
        }
        if self.replies.reading() {
            self.read_key(&key);
            return None;
        }
        let open = !self.questions.is_empty();
        let answering = open || self.displayed.is_some() || self.answering.is_some();
        if matches!(key, Key::Up | Key::Down | Key::PageUp | Key::PageDown)
            && !answering
            && self.confirmation.is_none()
        {
            self.replies.moved();
        }
        let height = self.left.max(1);
        match key {
            Key::Next if self.questions.len() > 1 => {
                self.selected = (self.selected + 1) % self.questions.len();
                self.response = Input::default();
                self.answering = None;
                self.focus();
            }
            // ⚠ A question may be about what the mode of its agent lets it do.
            Key::Mode | Key::Replies if answering || self.confirmation.is_some() => {
                self.hint = "Answer the question first.".into();
            }
            Key::Replies => {
                if !self.question_visible {
                    self.read_key(&key);
                }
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
            Key::Enter if answering => return self.answer(at, settle),
            Key::Enter => {
                let typed = self.draft.take();
                // ⚠ A command answers nothing: none is dropped as an answer is that
                // came before its question was read.
                let answers = self.confirmation.is_some() && command(&typed).is_none();
                if answers && self.shown.is_none_or(|since| at < since + settle) {
                    self.hint = "Read the question and answer again.".into();
                    return None;
                }
                if self.confirmation.is_none() {
                    self.replies.moved();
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
        let room = body_height(height);
        let line = roomy.then(|| {
            Row::of(
                Paint::DIM,
                "─".repeat(wide / (1 + usize::from(is_drawn_wide()))),
            )
        });
        let mut body = Vec::new();
        let mut hint = self.hint.clone();
        let mut answers = false;
        let status = match self.questions.is_empty() {
            true => self.status,
            false => Status::Asks,
        };
        let mut rows = vec![self.who.header(status.row(), wide), self.who.list(wide)];
        rows.extend(roomy.then(Row::default));
        if self.replies.reading() {
            self.read_rows(&mut rows, room, wide, line);
            return rows;
        }
        let question = self.questions.get(self.selected);
        self.displayed = question.map(|q| q.request.revision);
        let prompt = question.map(|q| &q.body).or(self.confirmation.as_ref());
        self.cramped = false;
        let mut sign = match self.who.next() {
            Some(next) => Row::of(self.who.paint(&next.id).bold(), NEXT),
            None => Row::of(Paint::BOLD, NEXT),
        };
        if let Some(prompt) = prompt {
            self.question_visible = true;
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
        let end = rows.len() + left;
        rows.extend(transcript);
        rows.resize(end, Row::default());
        rows.extend(body);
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
        let replies = self.replies.shortcut();
        if !answers && self.confirmation.is_none() && hint.is_empty() && self.replies.paused() {
            hint.clone_from(&replies);
        }
        let keys = match self.place {
            Some(_) => [
                "PgDn · newer",
                &replies,
                "Enter · send",
                "Ctrl-C · stop or exit",
            ],
            None => [
                "Enter · send",
                &replies,
                "PgUp/PgDn · scroll",
                "Ctrl-C · stop or exit",
            ],
        };
        rows.push(self.who.foot(&hint, self.picked.as_ref(), &keys, wide));
        rows
    }
}

/// `text`, this program's own word, a line each.
fn own(text: &str) -> Vec<(String, Tone)> {
    let text = lines(text.trim_end_matches('\n'));
    text.split('\n')
        .map(|line| (line.to_owned(), Tone::Own))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::transcript::BAR;
    use super::*;
    use crate::acp::event::{Danger, Ending, Permission, PermissionEnded};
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

    fn press(display: &Interactive, keys: impl IntoIterator<Item = Key>) {
        let at = Instant::now();
        for key in keys {
            assert!(display.key(key, at).is_none());
        }
    }

    fn publish(display: &Interactive, count: usize) {
        display.replies(count, |i| {
            let id = if i % 2 == 0 { "agent" } else { "other" };
            let words = (0..30)
                .map(|n| format!("answer {i} row {n}\n"))
                .collect::<String>();
            Reply::new(2 * i + 2, id, "Ada", &words, "")
        });
    }

    #[test]
    fn replies_follow_authors_and_only_the_marked_passage_travels() {
        use Key::{Down, Left, Next, Replies, Right, Up};
        let d = Interactive::new(Duration::ZERO);
        let mut who = two(true);
        for agent in &mut who.agents {
            agent.twin = true;
            agent.name = format!("Ada ({})", agent.id);
        }
        d.stands(who);
        let frame = || plain(&d.frame(90, 20).unwrap());
        frame();
        let space = || Key::Text(' ');
        press(&d, [Replies]);
        assert!(frame().contains("No replies ready yet"));
        publish(&d, 1);
        assert!(frame().contains("1 reply"));
        press(&d, [Replies, Left, Right, space(), space()]);
        let only = frame();
        assert!(only.contains("All 1/1") && only.contains("Space mark A"));
        publish(&d, 4);
        assert!(frame().contains("All 1/4"));
        press(&d, [Next, Left, Up, Down, space(), Next]);
        assert!(frame().contains("Ada (other) 1/2   A #2"));
        press(&d, [Right, Right, Down, Down, space(), Next, Left]);
        let both = d.frame(32, 8).unwrap();
        assert!(both[2].to_string().starts_with("* A  #2 Ada (agent)"));
        assert!(both[4].to_string().contains("B  #8 Ada (other)"));
        assert_eq!(both[3].to_string(), "│ answer 0 row 1");
        assert_eq!(both[5].to_string(), "│ answer 3 row 2");
        assert!(both.iter().all(|row| row.width() < 32 && !row.is_typed()));
        press(&d, [space()]);
        assert!(frame().contains("All 1/4   A #8"));
        press(&d, [Right, space(), space()]);
        assert!(frame().contains("All 2/4   A #8"));
        press(&d, [Next, Right, space()]);
        let same = frame();
        assert!(same.contains("A  #8 Ada (other)") && same.contains("B  #6 Ada (agent)"));
        press(&d, [space(), Next, Right]);
        assert!(frame().contains("Ada (other) 2/2   A marked"));
        press(&d, [Left, space()]);
        let same = frame();
        assert!(same.contains("A  #8 Ada (other)") && same.contains("B  #4 Ada (other)"));
    }

    #[test]
    fn a_small_pane_keeps_the_original_author_and_passage_when_it_grows() {
        let d = Interactive::new(Duration::ZERO);
        d.stands(two(true));
        let long = "before\n".repeat(8) + "last";
        d.replies(2, |i| {
            Reply::new(
                i + 1,
                "agent",
                "Former · a much longer model label",
                &long,
                "",
            )
        });
        d.frame(32, 8);
        press(
            &d,
            [Key::Replies, Key::Text(' '), Key::Left, Key::Text(' ')],
        );
        press(&d, (0..10).map(|_| Key::Down));
        let pair = d.frame(32, 8).unwrap();
        assert!(pair[4].to_string().contains("Former"));
        assert_eq!(pair[5].to_string(), "│ last");
        press(&d, [Key::Text(' '), Key::Down]);
        assert_eq!(d.frame(90, 20).unwrap()[4].to_string(), "│ last");
    }

    #[test]
    fn comparing_keeps_three_passages_through_growth_and_resize() {
        use Key::{Down, Left, PageDown, PageUp, Replies};
        for (paint, wrap, columns) in [(false, false, 60), (true, false, 40), (true, true, 40)] {
            let d = Interactive::new(Duration::ZERO);
            publish(&d, 2);
            let say = |text: &str| d.say(&source(), Some("growing"), "Ada", text, false);
            let lines = |n| (0..n).map(|i| format!("line {i}\n")).collect::<String>();
            say(&lines(60));
            let bottom = |columns| d.frame(columns, 20).unwrap()[15].to_string();
            assert_eq!(bottom(60), "│ line 59");
            press(&d, [PageUp]);
            if paint {
                assert_eq!(bottom(60), "│ line 46");
            }
            press(
                &d,
                [
                    Replies,
                    Down,
                    Key::Text(' '),
                    Left,
                    Key::Text(' '),
                    PageDown,
                    Left,
                    Down,
                ],
            );
            d.frame(60, 20);
            say(
                &format!("{}\n", "a".repeat(if wrap { 48 } else { 4 })).repeat(if paint {
                    60
                } else {
                    30
                }),
            );
            assert!(plain(&d.frame(31, 7).unwrap()).contains("Resize"));
            let pair = d.frame(columns, 20).unwrap();
            assert_eq!(pair[4].to_string(), "│ answer 1 row 2");
            assert_eq!(pair[10].to_string(), "│ answer 0 row 6");
            press(&d, [Replies]);
            assert_eq!(bottom(columns), "│ line 46");
            press(&d, (0..12).map(|_| PageDown));
            bottom(columns);
            press(&d, [Replies]);
            say("latest");
            press(&d, [Replies]);
            assert_eq!(bottom(columns), "│ latest");
        }
        let d = Interactive::new(Duration::ZERO);
        let long = format!(
            "{}passage{}\n{}",
            "x".repeat(55),
            "y".repeat(20),
            "tail\n".repeat(13)
        );
        d.replies(1, |_| Reply::new(2, "a", "Ada", &long, ""));
        d.note(&own(&"before\n".repeat(15)));
        d.say(&source(), None, "Ada", &long, false);
        d.frame(60, 20);
        press(&d, [PageUp, Replies, Down]);
        assert!(d.frame(40, 20).unwrap()[4].to_string().contains("passage"));
        press(&d, [Replies]);
        assert!(d.frame(40, 20).unwrap()[15].to_string().contains("passage"));
    }

    #[test]
    fn scrolling_or_sending_while_paused_changes_where_chat_returns() {
        use Key::{PageUp, Replies};
        let d = Interactive::new(Duration::ZERO);
        publish(&d, 2);
        d.note(&own(&(0..60)
            .map(|i| format!("line {i}\n"))
            .collect::<String>()));
        let bottom = || d.frame(60, 20).unwrap()[15].to_string();
        bottom();
        press(&d, [PageUp, PageUp, Replies]);
        d.preview("new notice").unwrap();
        assert_eq!(bottom(), "new notice");
        press(&d, [PageUp, Replies, Replies]);
        assert_eq!(bottom(), "line 47");
        press(&d, [Replies]);
        d.preview("next notice").unwrap();
        bottom();
        assert!(matches!(enter(&d, "go"), Some(Event::Typed(_, _))));
        d.note(&own("latest"));
        press(&d, [Replies, Replies]);
        assert_eq!(bottom(), "latest");
    }

    #[test]
    fn reader_keys_never_reach_a_question_or_draft_even_during_a_draw() {
        use Key::{Enter, Left, Mode, PageDown, Replies, Text};
        let (send, frames) = std::sync::mpsc::channel();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let d = Interactive::new(Duration::ZERO).with_painter(move |rows| {
            send.send(plain(rows)).unwrap();
            let _ = wait.recv();
            Ok(())
        });
        d.stands(two(true));
        publish(&d, 2);
        d.frame(90, 16);
        press(
            &d,
            [
                Text('a'),
                Text('b'),
                Left,
                Replies,
                Text(' '),
                Left,
                Text(' '),
                Left,
                Mode,
                Enter,
            ],
        );
        assert!(plain(&d.frame(90, 16).unwrap()).contains("* A  #4"));
        ask(&d, 1, "first");
        let paint = || d.paint(90, 16).unwrap();
        let stale = std::thread::scope(|scope| {
            let drawing = scope.spawn(paint);
            assert!(
                frames
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .contains("first")
            );
            let stale = Instant::now();
            assert!(enter(&d, "/stop").is_none());
            ask(&d, 2, "revised");
            d.hear(
                &source(),
                &AgentEvent::PermissionEnded(PermissionEnded {
                    id: json!(101),
                    how: Ending::Withdrawn,
                }),
                Path::new("/"),
            );
            press(&d, [Text(' '), Mode, Enter]);
            drop(release);
            drawing.join().unwrap();
            stale
        });
        ask(&d, 3, &"read this\n".repeat(18));
        let draw = || {
            paint();
            frames.recv_timeout(Duration::from_secs(5)).unwrap()
        };
        assert!(draw().contains("Page 1/"));
        press(&d, [Replies]);
        assert!(draw().contains("Approval"));
        for _ in 0..20 {
            press(&d, [PageDown]);
            if draw().contains("only this once") {
                break;
            }
        }
        assert!(d.key(Enter, stale).is_none());
        assert!(matches!(enter(&d, "yes"), Some(Event::Answer(_))));
        d.hear(
            &source(),
            &AgentEvent::PermissionEnded(PermissionEnded {
                id: json!(101),
                how: Ending::Withdrawn,
            }),
            Path::new("/"),
        );
        draw();
        press(&d, "more words".chars().map(Text));
        assert!(draw().contains("› amore wordsb"));
        press(&d, [Replies]);
        assert!(draw().contains("* A  #4"));
        press(&d, [Replies, Text(' '), Mode, Enter]);
        assert!(draw().contains("› amore wordsb"));
        assert!(matches!(enter(&d,"!"),Some(Event::Typed(text,_)) if text=="amore words!b"));
        press(&d, [Replies]);
        draw();
        d.confirm(Some("Send it?"));
        assert!(draw().contains("Send it?"));
        d.confirm(None);
        press(&d, [Replies]);
        assert!(draw().contains("back to replies"));
        press(&d, [Replies]);
        assert!(draw().contains("Ctrl-G back"));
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
}
