//! A terminal view of the chat. Questions have their own area: text from an
//! agent cannot move a question off the screen or supply one of its answers.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::Event;
use super::call::on_one_line;
use super::names::{command, stops};
use super::screen::{lines, question, tool_row};
use crate::acp::event::{AgentEvent, Ending, Permission, Source, Stop};
use crate::text::{folded, printable};

/// Keys the first interactive screen uses. The terminal owns Ctrl-C and EOF.
pub enum Key {
    Text(char),
    Backspace,
    Clear,
    Next,
    PageUp,
    PageDown,
    Enter,
}

type Painter = Box<dyn Fn(&[String]) -> io::Result<()> + Send>;

/// Shared by the chat and the terminal. Drawing and reading never hold the
/// view's lock over I/O, so an agent can finish even while its question is on
/// screen. ⚠ The chat itself draws only what has to be seen before a message
/// goes, and waits for the terminal to take that.
pub struct Interactive {
    pub(super) settle: Duration,
    view: Mutex<View>,
    painter: Option<Mutex<Painter>>,
}

#[derive(Default)]
struct View {
    entries: Vec<String>,
    messages: HashMap<(Source, Option<String>), usize>,
    tools: HashMap<(Source, String), usize>,
    agent: String,
    status: &'static str,
    questions: Vec<Question>,
    confirmation: Option<String>,
    selected: usize,
    page: usize,
    pages: usize,
    painted: Option<usize>,
    // The person may still be looking at a question that has just ended.
    displayed: Option<u64>,
    shown: Option<Instant>,
    scroll: usize,
    draft: String,
    // A response stays attached to what was on screen at the first key.
    response: String,
    answering: Option<u64>,
    hint: String,
    size: (usize, usize),
    dirty: bool,
}

struct Question {
    source: Source,
    request: Permission,
    body: String,
}

impl Interactive {
    #[must_use]
    pub fn new(settle: Duration) -> Self {
        Self {
            settle,
            painter: None,
            view: Mutex::new(View {
                status: "Ready",
                dirty: true,
                ..View::default()
            }),
        }
    }

    /// Serialize terminal writes without holding the chat state during I/O.
    #[must_use]
    pub fn with_painter(
        mut self,
        draw: impl Fn(&[String]) -> io::Result<()> + Send + 'static,
    ) -> Self {
        self.painter = Some(Mutex::new(Box::new(draw)));
        self
    }

    pub fn paint(&self, columns: usize, rows: usize) -> io::Result<()> {
        if let Some(painter) = &self.painter {
            let draw = painter.lock().expect("terminal painter");
            if let Some(frame) = self.frame(columns, rows) {
                draw(&frame)?;
            }
        }
        Ok(())
    }

    /// Draws `notice` now, as part of the usual frame: the next scheduled
    /// repaint can come after the agent has already replied. One too long for
    /// the screen shows its end, and scrolling back shows the rest.
    pub(super) fn preview(&self, notice: &str) -> io::Result<()> {
        let Some(painter) = &self.painter else {
            self.note(notice);
            return Ok(());
        };
        let draw = painter.lock().expect("terminal painter");
        let mut view = self.view();
        let (width, height) = view.size;
        view.scroll = 0;
        view.push(lines(notice.trim_end_matches('\n')));
        view.dirty = false;
        let frame = view.frame(width, height);
        drop(view);
        draw(&frame)
    }

    fn view(&self) -> MutexGuard<'_, View> {
        self.view.lock().expect("interactive display")
    }

    pub(super) fn begin(&self, by: &str, message: &str) {
        let mut view = self.view();
        view.agent = printable(by);
        view.status = "Working";
        view.scroll = 0;
        view.push(format!("You  ›  {}", lines(message)));
    }

    pub(super) fn note(&self, text: &str) {
        if !text.is_empty() {
            self.view().push(lines(text.trim_end_matches('\n')));
        }
    }

    pub(super) fn confirm(&self, question: Option<&str>) {
        let mut view = self.view();
        view.confirmation = question.map(lines);
        view.focus();
        view.scroll = 0;
    }

    pub(super) fn say(&self, source: &Source, id: Option<&str>, by: &str, text: &str, whole: bool) {
        let mut view = self.view();
        let key = (source.clone(), id.map(str::to_owned));
        let text = lines(text);
        let entry = || format!("{}  ›  {text}", printable(by));
        let row = view.messages.get(&key).copied();
        match row {
            Some(i) if whole => {
                view.entries[i] = if text.is_empty() {
                    String::new()
                } else {
                    entry()
                };
            }
            Some(i)
                if !view.entries[i].is_empty() && (id.is_some() || i + 1 == view.entries.len()) =>
            {
                view.entries[i].push_str(&text)
            }
            _ if !text.is_empty() => {
                let i = view.push(entry());
                view.messages.insert(key, i);
            }
            _ => {}
        }
        view.dirty = true;
    }

    pub(super) fn hear(&self, source: &Source, event: &AgentEvent, cwd: &Path) {
        let mut view = self.view();
        let by = if view.agent.is_empty() {
            printable(&source.agent)
        } else {
            view.agent.clone()
        };
        match event {
            AgentEvent::ToolCall(tool) => {
                let key = (source.clone(), tool.call.id.clone());
                let row = tool_row(&tool.call, &printable(&source.agent), cwd);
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
                view.push(format!(
                    "Permission {} · {how}",
                    on_one_line(&end.id.to_string())
                ));
            }
            AgentEvent::TurnEnded(result) => {
                view.status = match result {
                    Ok(Stop::EndTurn) => "Finished",
                    Ok(Stop::Cancelled) => "Stopped",
                    Ok(Stop::Refusal) => "Refused",
                    Ok(Stop::Unsaid) => "Ended",
                    Ok(_) => "Stopped",
                    Err(_) => "Failed",
                };
            }
            // The chat passes only public messages to say(). Its own
            // notices include background work, child agents and errors.
            _ => return,
        }
        view.dirty = true;
    }

    /// Updated rows, with the input last. A question starts taking answers
    /// only once its last page has been displayed and had time to be read.
    pub fn frame(&self, columns: usize, rows: usize) -> Option<Vec<String>> {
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
    fn push(&mut self, row: String) -> usize {
        self.dirty = true;
        self.entries.push(row);
        self.entries.len() - 1
    }

    fn find(&self, source: &Source, id: &serde_json::Value) -> Option<usize> {
        self.questions
            .iter()
            .position(|q| q.source == *source && q.request.id == *id)
    }

    fn focus(&mut self) {
        self.page = 0;
        self.pages = 1;
        self.painted = None;
        self.shown = None;
        self.hint.clear();
        self.dirty = true;
    }

    fn key(&mut self, key: Key, at: Instant, settle: Duration) -> Option<Event> {
        if self.size.0 < 32 || self.size.1 < 8 {
            return None;
        }
        let open = !self.questions.is_empty();
        let answering = open || self.displayed.is_some() || self.answering.is_some();
        let height = self.size.1.saturating_sub(4);
        match key {
            Key::Next if self.questions.len() > 1 => {
                self.selected = (self.selected + 1) % self.questions.len();
                self.response.clear();
                self.answering = None;
                self.focus();
            }
            Key::PageUp | Key::PageDown if open || self.pages > 1 => {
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
            Key::PageUp => self.scroll = self.scroll.saturating_add(height),
            Key::PageDown => self.scroll = self.scroll.saturating_sub(height),
            Key::Enter if answering => {
                let text = std::mem::take(&mut self.response);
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
                // ⚠ A command answers nothing: none is dropped as an answer is that
                // came before its question was read.
                let answers = self.confirmation.is_some() && command(&self.draft).is_none();
                if answers && self.shown.is_none_or(|since| at < since + settle) {
                    self.hint = "Read the question and answer again.".into();
                    self.draft.clear();
                    return None;
                }
                self.scroll = 0;
                self.hint.clear();
                return Some(Event::Typed(std::mem::take(&mut self.draft), at));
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
                    self.response.push(c);
                } else {
                    self.draft.push(c);
                }
            }
            Key::Backspace | Key::Clear => {
                let text = if answering {
                    &mut self.response
                } else {
                    &mut self.draft
                };
                if matches!(key, Key::Clear) {
                    text.clear();
                } else {
                    text.pop();
                }
                if text.is_empty() {
                    self.answering = None;
                }
                self.hint.clear();
            }
            _ => {}
        }
        None
    }

    fn frame(&mut self, width: usize, height: usize) -> Vec<String> {
        if width < 32 || height < 8 {
            return vec!["Resize terminal (32 x 8)".into()];
        }
        let clip = |text: &str| folded(text, width).remove(0);
        let rule = "─".repeat(width - 1);
        let mut body = Vec::new();
        let room = height - 4;
        let mut footer = self.hint.clone();
        let mut input = &self.draft;
        let status = if self.questions.is_empty() {
            self.status
        } else {
            "Waiting for approval"
        };
        let header = clip(&format!("Telmoni   {}   {status}", self.agent));
        let question = self.questions.get(self.selected);
        self.displayed = question.map(|q| q.request.revision);
        let prompt = question.map(|q| &q.body).or(self.confirmation.as_ref());
        if let Some(prompt) = prompt {
            let lines = wrap(prompt, width);
            let per_page = room - 1;
            self.pages = lines.len().div_ceil(per_page).max(1);
            let first = self.page * per_page;
            let last = self.page + 1 == self.pages;
            self.painted = Some(self.page);
            if last {
                self.shown.get_or_insert_with(Instant::now);
            }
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
                    printable(&q.source.agent)
                );
                input = &self.response;
                if footer.is_empty() {
                    footer = "Number or yes/no   Enter · answer   Ctrl-C · stop".into();
                }
            }
            if self.pages > 1 {
                heading = format!("Page {}/{}   {heading}", self.page + 1, self.pages);
                if !last {
                    footer = "PgDn · read the rest first".into();
                }
            }
            body.push(clip(&heading));
            body.extend(lines.into_iter().skip(first).take(per_page));
        } else if self.answering.is_some() {
            footer = "Question ended. Enter discards the answer.".into();
            input = &self.response;
        }
        let left = room - body.len();
        let mut transcript = Vec::new();
        for text in self.entries.iter().rev().filter(|text| !text.is_empty()) {
            if transcript.len() >= left + self.scroll {
                break;
            }
            transcript.extend(wrap(text, width).into_iter().rev());
        }
        if self.questions.is_empty() {
            self.scroll = self.scroll.min(transcript.len().saturating_sub(left));
        }
        let mut rows = vec![header, rule];
        rows.extend(transcript.into_iter().skip(self.scroll).take(left).rev());
        rows.resize(2 + left, String::new());
        rows.extend(body);
        if footer.is_empty() {
            footer = "Enter · send   PgUp/PgDn · scroll   Ctrl-C · stop or exit".into();
        }
        rows.push(clip(&footer));
        let draft = printable(input);
        let last = folded(&draft, width - 3).pop().unwrap_or_default();
        rows.push(format!("› {last}"));
        rows
    }
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    text.split('\n')
        .flat_map(|line| folded(line, width))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp::event::{Danger, PermissionEnded};
    use serde_json::json;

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
            sent.send(rows.join("\n")).unwrap();
            Ok(())
        });
        display.paint(80, 12).unwrap();
        received.try_recv().unwrap();
        display.note(&"earlier\n".repeat(30));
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
            sent.send(rows.to_vec()).unwrap();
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
        assert!(frame[0].starts_with("Telmoni") && frame[7].starts_with('›'));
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
        let frame = || display.frame(62, 10).unwrap().join("\n");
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
        let frame = || display.frame(90, 20).unwrap().join("\n");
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
        let frame = || display.frame(90, 20).unwrap().join("\n");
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
        display.note(&"other output\n".repeat(30));
        let frame = display.frame(80, 12).unwrap();
        assert!(frame.iter().any(|line| line == "Undo these edits?"));
        display.frame(18, 5);
        assert!(enter(&display, "yes").is_none());
        ask(&display, 1, "please");
        display.frame(80, 12);
        display.frame(30, 6);
        assert!(enter(&display, "yes").is_none());
    }

    /// Nothing can hold up what an agent does without asking, here either: its
    /// row says that it did not, once it is done.
    #[test]
    fn what_destroys_work_unasked_is_said_in_its_row() {
        use crate::acp::Protocol;
        let display = Interactive::new(Duration::ZERO);
        display.begin("Fake", "go");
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
            display.frame(100, 12).unwrap().join("\n")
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
        let frame = display.frame(90, 20).unwrap().join("\n");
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
        let frame = display.frame(80, 15).unwrap().join("\n");
        assert!(!frame.contains("original") && !frame.contains('\u{1b}'));
        assert!(frame.contains("corrected") && frame.contains("second"));
        display.say(&source(), Some(&id), "Ada", "", true);
        let frame = display.frame(80, 15).unwrap().join("\n");
        assert!(!frame.contains("corrected") && frame.contains("second"));
    }
}
