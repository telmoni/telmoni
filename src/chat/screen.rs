//! What the chat draws: an agent's text, its tool calls and their changes.

use std::collections::HashMap;
use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::Value;
use tracing::debug;

use super::{Ask, Ended, Name, Question, TOO_SOON, Terminal, YES_OR_NO, check, yes_or_no};
use crate::acp::{self, protocol, text};
use crate::transport::printable;

/// A tool call as far as its updates have described it.
#[derive(Default)]
pub(super) struct Tool {
    pub(super) title: String,
    pub(super) command: Option<String>,
    kind: protocol::ToolKind,
    shown: bool,
    content: Vec<protocol::ToolCallContent>,
    status: protocol::ToolCallStatus,
    raw_output: Option<String>,
    raw_shown: bool,
}

impl Tool {
    fn done(&self) -> bool {
        matches!(
            self.status,
            protocol::ToolCallStatus::Completed | protocol::ToolCallStatus::Failed
        )
    }
}

/// Keeps in `said` the text `update` adds to a turn.
pub(super) fn said_in(said: &mut String, update: &protocol::SessionUpdate) {
    match update {
        protocol::SessionUpdate::AgentMessageChunk(chunk) => {
            if let protocol::ContentBlock::Text(chunk) = &chunk.content {
                said.push_str(&chunk.text);
            }
        }
        // Text either side of a tool is two things said.
        protocol::SessionUpdate::ToolCall(_) | protocol::SessionUpdate::ToolCallUpdate(_)
            if !said.is_empty() && !said.ends_with('\n') =>
        {
            said.push('\n');
        }
        _ => {}
    }
}

/// The text of an answer its agent revised, which replaces what the turn kept.
pub(super) fn revised_text(chunks: &[protocol::ContentChunk]) -> String {
    chunks
        .iter()
        .filter_map(|chunk| match &chunk.content {
            protocol::ContentBlock::Text(part) => Some(part.text.as_str()),
            _ => None,
        })
        .collect()
}

/// What an update says of a tool call, whichever of the protocol's two
/// updates carries it.
pub(super) struct Called<'a> {
    id: &'a str,
    title: Option<&'a str>,
    kind: Option<protocol::ToolKind>,
    status: Option<protocol::ToolCallStatus>,
    pub(super) content: &'a [protocol::ToolCallContent],
    content_changed: bool,
    terminal_change: Option<&'a str>,
    input: Option<&'a Value>,
    output: Option<&'a Value>,
}

impl<'a> Called<'a> {
    pub(super) fn of(update: &'a protocol::SessionUpdate) -> Option<Self> {
        match update {
            protocol::SessionUpdate::ToolCall(call) => Some(Self {
                id: &call.tool_call_id.0,
                title: Some(&call.title),
                kind: Some(call.kind),
                status: Some(call.status),
                content: &call.content,
                content_changed: true,
                terminal_change: None,
                input: call.raw_input.as_ref(),
                output: call.raw_output.as_ref(),
            }),
            protocol::SessionUpdate::ToolCallUpdate(call) => Some(Self {
                id: &call.tool_call_id.0,
                title: call.fields.title.as_deref(),
                kind: call.fields.kind,
                status: call.fields.status,
                content: call.fields.content.as_deref().unwrap_or_default(),
                content_changed: call.fields.content.is_some(),
                terminal_change: call
                    .meta
                    .as_ref()
                    .and_then(|meta| meta.get(acp::TERMINAL_CHANGE))
                    .and_then(Value::as_str),
                input: call.fields.raw_input.as_ref(),
                output: call.fields.raw_output.as_ref(),
            }),
            _ => None,
        }
    }
}

/// What a screen keeps between the updates it draws.
#[derive(Default)]
pub(super) struct Drawing {
    /// Text has been written since the last newline.
    mid_line: bool,
    tools: HashMap<String, Tool>,
}

impl Drawing {
    /// The tool call the permission `request` is about, as far as
    /// its updates have described it.
    pub(super) fn tool_called(
        &self,
        request: &protocol::RequestPermissionRequest,
    ) -> Option<&Tool> {
        self.tools
            .get(&*request.tool_call.tool_call_id.0)
            .filter(|tool| !tool.done())
    }
}

/// The most lines of what a tool printed that are drawn.
const OUTPUT_LIMIT: usize = 40;

/// What the person sees: text as it streams, and a line for everything else.
pub(super) struct Screen<'a, 'b> {
    out: &'a mut dyn Write,
    /// Where a person at a terminal is told what to type.
    pub(super) hint: Option<&'b mut dyn Write>,
    pub(super) prompt: Option<&'b mut dyn FnMut(Option<Question>)>,
    pub(super) names: Option<&'b mut dyn FnMut(Vec<Name>)>,
    pub(super) board: Option<&'b mut dyn FnMut(Option<Vec<String>>)>,
    pub(super) settle: Duration,
    colour: bool,
    pub(super) drawing: Drawing,
}

impl<'a, 'b> Screen<'a, 'b> {
    pub(super) fn confirmation(&mut self, shown: Instant, line: &str) -> Result<Option<bool>> {
        if shown.elapsed() < self.settle {
            self.aside(TOO_SOON)?;
            return Ok(None);
        }
        let Some(approved) = yes_or_no(line) else {
            self.aside(YES_OR_NO)?;
            return Ok(None);
        };
        // A command typed as soon as the outcome appears belongs to the message prompt.
        if let Some(prompt) = self.prompt.as_mut() {
            prompt(None);
        }
        Ok(Some(approved))
    }

    pub(super) fn new(out: &'a mut dyn Write, terminal: Option<Terminal<'b>>) -> Self {
        let (hint, prompt, names, board, settle, colour) = match terminal {
            Some(terminal) => (
                Some(terminal.hint),
                terminal.prompt,
                terminal.names,
                terminal.board,
                terminal.settle,
                terminal.colour,
            ),
            None => (None, None, None, None, Duration::ZERO, false),
        };
        Self {
            out,
            hint,
            prompt,
            names,
            board,
            settle,
            colour,
            drawing: Drawing::default(),
        }
    }

    /// A screen nobody sits at, which draws onto `out` from where
    /// `drawing` left off: a run's turn is drawn so, to be shown whole
    /// once it ends.
    pub(super) fn apart(out: &'a mut dyn Write, drawing: Drawing) -> Self {
        Self {
            drawing,
            ..Self::new(out, None)
        }
    }

    /// What it keeps for the next update it is to draw.
    pub(super) fn drawing(self) -> Drawing {
        self.drawing
    }

    /// `text` for a person at a terminal, and for nobody else.
    pub(super) fn hint(&mut self, text: &str) -> Result<()> {
        if let Some(hint) = self.hint.as_mut() {
            write!(hint, "{text}")?;
            hint.flush()?;
        }
        Ok(())
    }

    /// A line the person must see to answer: beside the chat when there is
    /// a terminal, since the chat itself may be going to a file.
    pub(super) fn aside(&mut self, line: &str) -> Result<()> {
        if self.hint.is_none() {
            return self.note(line);
        }
        self.end_line()?;
        self.hint(&format!("{line}\n"))
    }

    /// The lines of a list the person asked for, each dimmed or not: beside
    /// the chat at a terminal, where one that takes colour dims them, else
    /// in the chat.
    pub(super) fn listed(&mut self, lines: &[(String, bool)]) -> Result<()> {
        self.end_line()?;
        for (line, dim) in lines {
            match self.hint.as_mut() {
                Some(hint) if *dim && self.colour => writeln!(hint, "\u{1b}[2m{line}\u{1b}[22m")?,
                Some(hint) => writeln!(hint, "{line}")?,
                None => writeln!(self.out, "{line}")?,
            }
        }
        if let Some(hint) = self.hint.as_mut() {
            hint.flush()?;
        }
        self.out.flush()?;
        Ok(())
    }

    /// `text` shown to the person under `heading`, each line marked as
    /// quoted: what an agent would be sent.
    pub(super) fn shown(&mut self, heading: &str, text: &str) -> Result<()> {
        let mut lines = vec![(heading.to_owned(), false)];
        check::quote(&mut lines, text);
        self.listed(&lines)
    }

    pub(super) fn end_line(&mut self) -> Result<()> {
        if self.drawing.mid_line {
            writeln!(self.out)?;
            self.drawing.mid_line = false;
        }
        self.out.flush()?;
        Ok(())
    }

    pub(super) fn note(&mut self, line: &str) -> Result<()> {
        self.end_line()?;
        writeln!(self.out, "{line}")?;
        self.out.flush()?;
        Ok(())
    }

    /// One `session/update`. A kind this chat does not draw is skipped.
    pub(super) fn update(&mut self, update: &protocol::SessionUpdate) -> Result<()> {
        match update {
            protocol::SessionUpdate::AgentMessageChunk(chunk) => {
                if let protocol::ContentBlock::Text(chunk) = &chunk.content
                    && !chunk.text.is_empty()
                {
                    let shown = lines(&chunk.text);
                    write!(self.out, "{shown}")?;
                    self.drawing.mid_line = !shown.ends_with('\n');
                    self.out.flush()?;
                }
            }
            update => match Called::of(update) {
                Some(called) => self.tool(&called)?,
                None => debug!("an update this chat does not draw"),
            },
        }
        Ok(())
    }

    /// Drawn again under a note: a terminal cannot take back what it has shown.
    pub(super) fn revised(&mut self, chunks: Vec<protocol::ContentChunk>) -> Result<()> {
        self.note("(the agent revised its answer)")?;
        for chunk in chunks {
            self.update(&protocol::SessionUpdate::AgentMessageChunk(chunk))?;
        }
        Ok(())
    }

    /// A tool call, drawn once what it is doing is known: a command as
    /// `$ command`, anything else by its title; then what it changed and
    /// what it printed, and whether it failed.
    fn tool(&mut self, called: &Called<'_>) -> Result<()> {
        let tool = self.drawing.tools.entry(called.id.to_owned()).or_default();
        if let Some(title) = called.title {
            title.clone_into(&mut tool.title);
        }
        if let Some(kind) = called.kind {
            tool.kind = kind;
        }
        if let Some(input) = called.input {
            tool.command = command(Some(input)).map(str::to_owned);
        }
        let was_failed = tool.status == protocol::ToolCallStatus::Failed;
        if let Some(status) = called.status {
            tool.status = status;
        }
        if let Some(output) = called.output
            && output.as_str() != tool.raw_output.as_deref()
        {
            tool.raw_output = output.as_str().map(str::to_owned);
            tool.raw_shown = false;
        }
        let failed = tool.status == protocol::ToolCallStatus::Failed;
        let done = tool.done();
        let heading = match (&tool.command, tool.kind) {
            (Some(command), _) => Some(format!("$ {}", printable(command))),
            // A command not yet named: wait for the update that names it.
            (None, protocol::ToolKind::Execute) if !done => None,
            (None, _) if tool.title.is_empty() && !done => None,
            (None, _) => Some(format!("· {}", printable(&tool.title))),
        };
        let takes_in = tool.command.is_none()
            && matches!(
                tool.kind,
                protocol::ToolKind::Read
                    | protocol::ToolKind::Search
                    | protocol::ToolKind::Fetch
                    | protocol::ToolKind::Think
            );
        let mut drawn = Vec::new();
        if let Some(preview) = called.terminal_change {
            if tool.shown && !takes_in {
                show_output(&mut drawn, preview);
            }
            if called.content_changed {
                tool.content = called.content.to_vec();
            }
            return self.draw_tool(drawn);
        }
        if !tool.shown
            && let Some(heading) = heading
        {
            tool.shown = true;
            drawn.push(heading);
        }
        if called.content_changed {
            for (index, part) in called.content.iter().enumerate() {
                if tool.content.get(index) == Some(part) {
                    continue;
                }
                match part {
                    protocol::ToolCallContent::Diff(change) => {
                        let path = change.path.to_string_lossy();
                        drawn.extend(diff(&path, change.old_text.as_deref(), &change.new_text));
                    }
                    // What a tool read, found or fetched is the agent's to read, not drawn.
                    part if !takes_in => {
                        if let Some(text) = tool_text(part)
                            && !(tool.raw_shown
                                && tool
                                    .raw_output
                                    .as_deref()
                                    .is_some_and(|raw| raw.lines().eq(text.lines())))
                        {
                            show_output(&mut drawn, text);
                        }
                    }
                    _ => {}
                }
            }
            tool.content = called.content.to_vec();
        }
        if done
            && !takes_in
            && !tool.raw_shown
            && let Some(raw) = &tool.raw_output
        {
            let text = tool.content.iter().filter_map(tool_text);
            if !text.clone().any(|part| raw.lines().eq(part.lines()))
                && !text.flat_map(str::lines).eq(raw.lines())
            {
                show_output(&mut drawn, raw);
            }
            tool.raw_shown = true;
        }
        if failed && !was_failed {
            drawn.push("  (failed)".to_owned());
        }
        self.draw_tool(drawn)
    }

    fn draw_tool(&mut self, drawn: Vec<String>) -> Result<()> {
        if !drawn.is_empty() {
            self.end_line()?;
            for line in drawn {
                writeln!(self.out, "{line}")?;
            }
            self.out.flush()?;
        }
        Ok(())
    }

    pub(super) fn ask(&mut self, ask: &mut Ask) -> Result<()> {
        ask.shown = Some(Instant::now());
        let choices: Vec<String> = ask
            .options
            .iter()
            .enumerate()
            .map(|(index, option)| format!("{}) {}", index + 1, printable(&option.1)))
            .collect();
        self.aside(&format!(
            "? {}\n  {}",
            printable(&ask.title),
            choices.join("   ")
        ))
    }

    /// The end of a turn: the line closed, and why it ended when that is
    /// anything but the agent having finished.
    pub(super) fn end_turn(&mut self, result: &Ended) -> Result<()> {
        self.drawing.tools.clear();
        match result {
            Ok(answer) => match answer.stop_reason {
                protocol::StopReason::EndTurn => self.end_line(),
                protocol::StopReason::Cancelled => self.note("(stopped)"),
                protocol::StopReason::MaxTokens => {
                    self.note("(stopped: the model reached its output limit)")
                }
                protocol::StopReason::MaxTurnRequests => {
                    self.note("(stopped: the agent reached its limit of steps)")
                }
                protocol::StopReason::Refusal => self.note("(the model refused)"),
                other => self.note(&format!("(stopped: {})", acp::stopped(other))),
            },
            Err(refusal) => self.note(&format!(
                "(the agent could not answer: {})",
                printable(&refusal.message)
            )),
        }
    }
}

fn tool_text(part: &protocol::ToolCallContent) -> Option<&str> {
    if let protocol::ToolCallContent::Content(block) = part
        && let protocol::ContentBlock::Text(text) = &block.content
        && !text.text.is_empty()
    {
        Some(&text.text)
    } else {
        None
    }
}

fn show_output(drawn: &mut Vec<String>, text: &str) {
    let printed = lines(text);
    let mut lines = printed.lines();
    drawn.extend(
        lines
            .by_ref()
            .take(OUTPUT_LIMIT)
            .map(|line| format!("  {line}")),
    );
    let more = lines.count();
    if more > 0 {
        drawn.push(format!("  ({more} more lines)"));
    }
}

/// The command a tool call's `input` says it runs, when it says.
pub(super) fn command(input: Option<&Value>) -> Option<&str> {
    input
        .and_then(|input| text(input, "command"))
        .filter(|command| !command.is_empty())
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

/// The most lines a side of a change may have and still be compared line by
/// line: the comparison's table is the two counts multiplied.
const DIFF_LIMIT: usize = 400;

/// A file change as lines: its path, then what left and what came.
pub(super) fn diff(path: &str, old: Option<&str>, new: &str) -> Vec<String> {
    let path = printable(path);
    let ending = old
        .filter(|old| *old != new && old.lines().eq(new.lines()))
        .map(|old| match (old.ends_with('\n'), new.ends_with('\n')) {
            (false, true) => "  (final newline added)",
            (true, false) => "  (final newline removed)",
            _ => "  (line endings changed)",
        });
    let old: Vec<&str> = old.map_or_default(|old| old.lines().collect());
    let new: Vec<&str> = new.lines().collect();
    let mut drawn = vec![format!("± {path}")];
    if let Some(ending) = ending {
        drawn.push(ending.to_owned());
    }
    if old.len() > DIFF_LIMIT || new.len() > DIFF_LIMIT {
        drawn.push(format!("  ({} lines became {})", old.len(), new.len()));
        return drawn;
    }
    // table[i][j]: the longest run of lines old[i..] and new[j..] share.
    let mut table = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            let shared = if old.get(i) == new.get(j) {
                cell(&table, i + 1, j + 1) + 1
            } else {
                cell(&table, i + 1, j).max(cell(&table, i, j + 1))
            };
            if let Some(slot) = table.get_mut(i).and_then(|row| row.get_mut(j)) {
                *slot = shared;
            }
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < new.len() {
        let (left, right) = (old.get(i), new.get(j));
        if left.is_some() && left == right {
            i += 1;
            j += 1;
        } else if let Some(right) = right
            && (left.is_none() || cell(&table, i, j + 1) > cell(&table, i + 1, j))
        {
            drawn.push(format!("  + {}", lines(right)));
            j += 1;
        } else if let Some(left) = left {
            drawn.push(format!("  - {}", lines(left)));
            i += 1;
        }
    }
    drawn
}

fn cell(table: &[Vec<usize>], i: usize, j: usize) -> usize {
    table
        .get(i)
        .and_then(|row| row.get(j))
        .copied()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A change is drawn as the lines that left and came, in order, and one
    /// too long to compare as its two sizes.
    #[test]
    fn a_change_is_drawn_line_by_line() {
        let changed = diff(
            "src/a.rs",
            Some("one\ntwo\nthree\n"),
            "one\n2\nthree\nfour\n",
        );
        assert_eq!(changed, ["± src/a.rs", "  - two", "  + 2", "  + four"]);
        assert_eq!(diff("new.txt", None, "hi\n"), ["± new.txt", "  + hi"]);
        let long = "x\n".repeat(DIFF_LIMIT + 1);
        let big = diff("big", Some(&long), "");
        assert_eq!(big, ["± big", "  (401 lines became 0)"]);
    }

    /// What an agent prints cannot move the cursor or hide text, and keeps
    /// its own lines.
    #[test]
    fn printed_text_keeps_lines_and_loses_escapes() {
        assert_eq!(lines("a\n\tb\u{1b}[2Jc\r\n"), "a\n\tb[2Jc\n");
    }
}
