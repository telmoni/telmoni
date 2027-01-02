//! The chat as the screen shows it: what was said and done, and where in that the
//! person reads.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use super::View;
use super::look::{Paint, Row, Tone};
use crate::chat::ToolRow;
use crate::text::{QUOTED, cut_at, exact, folded_at, is_drawn_wide, on_one_line, untabbed, width};

/// What stands beside each row of an agent's words and work, in its colour. ⚠
/// Nothing of this program's own has it: that is how the two are told apart.
pub(super) const BAR: &str = "│ ";

/// What stands before an agent's name above its words. ⚠ Nothing of this
/// program's own begins so, whatever an agent calls itself.
const NAMED: &str = "● ";

/// Where the person reads, scrolled back: the last row on the screen. ⚠ Held by
/// what it is in, not by how far the end is, which moves as an agent goes on.
#[derive(Clone, Copy)]
pub(super) struct Place {
    pub(super) block: usize,
    pub(super) row: Passage,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Viewport {
    pub(super) width: usize,
    pub(super) roomy: bool,
    pub(super) height: usize,
    pub(super) bottom: Option<Place>,
    pub(super) older: bool,
    pub(super) newer: bool,
}

/// The first byte of the row in its logical line, before margins or fold marks.
/// A growing block can gain a different number of rows on either side of it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Passage {
    Gap,
    Heading,
    Text(usize, usize),
    Part(Part, usize, usize),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Part {
    Title,
    Diff(usize),
    Output,
    Warning,
}

pub(super) type Block = Vec<(Passage, Row)>;

impl Passage {
    pub(super) fn at(self, rows: &[(Self, Row)]) -> usize {
        rows.partition_point(|(start, _)| *start <= self)
            .saturating_sub(1)
    }
}

/// One thing the transcript shows.
pub(super) enum Entry {
    /// A message of the person's, and the id of the agent it went to.
    Asked {
        to: String,
        text: String,
    },
    /// What an agent said: its id, where that is known, and its name.
    Said {
        by: String,
        name: String,
        text: String,
    },
    /// A tool call of the agent with that id.
    Called {
        by: String,
        tool: Box<ToolRow>,
    },
    Change {
        heading: String,
        lines: Vec<String>,
    },
    Sent(Box<Handoff>),
    /// An agent that is here: its id, and what it is called.
    Here {
        by: String,
        name: String,
    },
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
            Self::Here { .. } | Self::Own(_) | Self::Change { .. } | Self::Sent(_) => Whose::Own,
        }
    }

    /// Whether there is anything of it to show: a message can be taken back.
    pub(super) fn is_shown(&self) -> bool {
        match self {
            Self::Said { text, .. } => !text.is_empty(),
            Self::Own(rows) => !rows.is_empty(),
            _ => true,
        }
    }
}

impl View {
    /// The rows of the transcript that `room` rows show, from where the person
    /// reads once that has moved as far as was asked for.
    pub(super) fn transcript(
        &mut self,
        width: usize,
        room: usize,
        roomy: bool,
    ) -> (Vec<Row>, Viewport) {
        if room == 0 {
            // A full-page question hides the chat without moving it.
            let hidden = Viewport {
                height: 0,
                ..self.visible.unwrap_or_default()
            };
            return (Vec::new(), hidden);
        }
        let end = self
            .entries
            .iter()
            .rposition(Entry::is_shown)
            .map_or(0, |i| i + 1);
        let from = self
            .origin
            .take()
            .and_then(|page| page.bottom)
            .or(self.place);
        let geometry = (width, roomy, is_drawn_wide());
        let mut previous = std::mem::take(&mut self.layouts);
        if self.geometry != geometry {
            previous.clear();
            self.geometry = geometry;
        }
        let mut drawn = HashMap::new();
        let mut block = |at: usize| -> Arc<Block> {
            let rows = drawn.entry(at);
            Arc::clone(rows.or_insert_with(|| {
                previous
                    .remove(&at)
                    .unwrap_or_else(|| Arc::new(self.block(at, width, roomy)))
            }))
        };
        let (mut at, mut rows) = match from.filter(|place| place.block <= end) {
            None => (end, block(end).len()),
            Some(place) => {
                let block = block(place.block);
                (place.block, (place.row.at(&block) + 1).min(block.len()))
            }
        };
        // Extra room below the chosen passage can expose later rows.
        // Keep the original byte through rewraps until its text disappears.
        let held = from.filter(|place| {
            self.moved == 0
                && place.block == at
                && rows > 0
                && self.still_here(*place, block(at)[rows - 1].0)
        });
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
        let older = loop {
            let take = left.min(room - shown.len());
            shown.extend(
                block(above)[left - take..left]
                    .iter()
                    .rev()
                    .map(|(_, row)| row.clone()),
            );
            if shown.len() >= room || above == 0 {
                break left > take
                    || above > 0
                        && (self.entries[..above - 1].iter().rev().any(Entry::is_shown)
                            || !block(0).is_empty());
            }
            above -= 1;
            left = block(above).len();
        };
        shown.reverse();
        // Further on: what was asked for, and what fills the screen.
        let mut on = self.moved.min(0).unsigned_abs() + room - shown.len();
        loop {
            let more = on.min(block(at).len() - rows);
            shown.extend(
                block(at)[rows..rows + more]
                    .iter()
                    .map(|(_, row)| row.clone()),
            );
            (rows, on) = (rows + more, on - more);
            if on == 0 || at == end {
                break;
            }
            (at, rows) = (at + 1, 0);
        }
        let older = older || shown.len() > room;
        shown.drain(..shown.len().saturating_sub(room));
        let last = block(at);
        let newer = rows < last.len() || at < end;
        let bottom = rows.checked_sub(1).map(|i| Place {
            block: at,
            row: last[i].0,
        });
        // The end may have come back to the reader because a reply shrank.
        // Only moving down to it resumes following.
        self.place = if newer || (from.is_some() && self.moved >= 0) {
            held.or(bottom)
        } else {
            None
        };
        self.moved = 0;
        // Only open details and snapshot diffs on this page keep their layout.
        drawn.retain(|&at, _| {
            at >= above
                && at <= bottom.map_or(0, |p| p.block)
                && at > 0
                && (self.open.contains(&(at - 1))
                    || matches!(self.entries[at - 1], Entry::Change { .. }))
        });
        self.layouts = drawn;
        (
            shown,
            Viewport {
                width,
                roomy,
                height: room,
                bottom,
                older,
                newer,
            },
        )
    }

    /// Preserve a byte through repeated rewraps, but forget deleted text
    /// before a growing reply can take us back to the old offset.
    pub(super) fn still_here(&self, place: Place, row: Passage) -> bool {
        if let Passage::Part(part, line, byte) = place.row {
            let Passage::Part(now, i, start) = row else {
                return false;
            };
            if part != now || line != i || byte == start {
                return part == now && line == i;
            }
            if let Entry::Called { tool, .. } = &self.entries[place.block - 1] {
                return tool
                    .line(part, line, self.open.contains(&(place.block - 1)))
                    .is_some_and(|s| byte < untabbed(&s, None).len());
            }
            return true;
        }
        let (Passage::Text(i, byte), Passage::Text(j, start)) = (place.row, row) else {
            return place.row == row || place.row == Passage::Gap;
        };
        if i != j || byte == start {
            return i == j;
        }
        match place.block.checked_sub(1).map(|at| &self.entries[at]) {
            Some(Entry::Said { text, .. }) => self
                .message(place.block - 1, text)
                .trim_matches('\n')
                .split('\n')
                .nth(i)
                .is_some_and(|line| byte < untabbed(line, None).len()),
            _ => true,
        }
    }

    /// The rows of one thing in the transcript, a blank one above it where it
    /// stands apart. The first is what to begin with, until something is said;
    /// each entry is one behind that.
    pub(super) fn block(&self, at: usize, width: usize, roomy: bool) -> Block {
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
            return starters
                .chain(apart.then(Row::default))
                .enumerate()
                .map(|(i, row)| (Passage::Text(i, 0), row))
                .collect();
        };
        let entry = &self.entries[at];
        if !entry.is_shown() {
            return Vec::new();
        }
        let inspecting = self.inspect.is_some();
        let before = (!inspecting)
            .then(|| self.entries[..at].iter().rfind(|entry| entry.is_shown()))
            .flatten();
        let whose = entry.whose();
        let goes_on = before.is_some_and(|before| before.whose() == whose);
        let apart = !goes_on || whose == Whose::Person;
        let mut rows = Block::new();
        if roomy && apart && before.is_some() {
            rows.push((Passage::Gap, Row::default()));
        }
        let mut heading = |row: Row| rows.push((Passage::Heading, row.cut(width - 1)));
        match entry {
            Entry::Asked { to, text } => {
                let mut who = Row::of(Paint::BOLD, "You");
                if !to.is_empty() {
                    who = who
                        .with(Paint::PLAIN, " → ")
                        .with(self.who.paint(to).bold(), self.heading(to, "", width - 7));
                }
                heading(who);
                rows.extend(words(self.message(at, text), width, None));
            }
            Entry::Said { by, name, text } => {
                let paint = self.who.paint(by);
                if apart {
                    let name = format!("{NAMED}{}", self.heading(by, name, width - 4));
                    heading(Row::of(paint.bold(), name));
                }
                rows.extend(words(
                    self.message(at, text).trim_matches('\n'),
                    width,
                    Some(paint),
                ));
            }
            Entry::Called { by, tool } => {
                let paint = self.who.paint(by);
                if apart {
                    let name = format!("{NAMED}{}", self.heading(by, "", width - 4));
                    heading(Row::of(paint.bold(), name));
                }
                tool.draw(&mut rows, width, paint, self.open.contains(&at));
            }
            Entry::Change {
                heading: title,
                lines,
            } => {
                heading(Row::of(Paint::BOLD, title));
                section(&mut rows, Part::Diff(0), lines, Tone::Change, width, None);
            }
            Entry::Sent(sent) => {
                let open = self.open.contains(&at);
                heading(sent.heading(self, open, width - 1));
                if open {
                    sent.expand(&mut rows, width);
                }
            }
            Entry::Here { by, name } => {
                heading(Row::of(self.who.paint(by).bold(), format!("{NAMED}{name}")));
            }
            Entry::Own(told) => wrap(&mut rows, told, width, None),
        }
        rows
    }

    fn heading(&self, id: &str, signed: &str, room: usize) -> String {
        let Some(agent) = self.who.agent(id) else {
            return if signed.is_empty() {
                self.name(id)
            } else {
                signed.to_owned()
            };
        };
        let whole = agent.signed(signed);
        if width(&whole) <= room {
            whole
        } else {
            self.who.called(agent, room)
        }
    }
}

/// A message, with the bar beside it only where an agent wrote it.
pub(super) fn words(text: &str, width: usize, agent: Option<Paint>) -> Block {
    let mut rows = Block::new();
    let mut fenced = false;
    let mut styles = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        let line = untabbed(line, None);
        if let Some(paint) = agent {
            styles.clear();
            markup(&line, paint, &mut fenced, &mut styles);
        }
        let mut spans = styles.as_slice();
        let mut folded = folded_at(&line, width - 3).into_iter().peekable();
        while let Some((at, body)) = folded.next() {
            let row = match agent {
                Some(paint) => {
                    let end = folded.peek().map_or(line.len(), |&(next, _)| next);
                    styled(
                        Row::of(paint, BAR),
                        body,
                        at..end,
                        end < line.len(),
                        &mut spans,
                    )
                }
                None => Row::of(Paint::PLAIN, format!("  {body}")),
            };
            rows.push((Passage::Text(i, at), row));
        }
    }
    rows
}

type Span = (Range<usize>, Paint);

/// Keep the delimiters visible. Closing a span can then change the paint
/// without changing the position of any of the words already on screen.
fn markup(line: &str, code: Paint, fenced: &mut bool, styles: &mut Vec<Span>) {
    let start = line.trim_start_matches(' ');
    let fence = start.strip_prefix("```").filter(|rest| {
        line.len() - start.len() <= 3 && !rest.contains('`') && rest.split_whitespace().count() <= 1
    });
    if *fenced || fence.is_some() {
        if let Some(tag) = fence
            && (!*fenced || tag.trim().is_empty())
        {
            *fenced = !*fenced;
        }
        if code != Paint::PLAIN {
            styles.push((0..line.len(), code));
        }
        return;
    }
    let title = line.trim_start_matches('#');
    if (1..=6).contains(&(line.len() - title.len())) && title.starts_with(' ') {
        styles.push((0..line.len(), Paint::BOLD));
        return;
    }
    let mut at = 0;
    for span in pairs(line, "`") {
        bold(line, at..span.start, styles);
        at = span.end;
        if code != Paint::PLAIN {
            styles.push((span, code));
        }
    }
    bold(line, at..line.len(), styles);
}

fn bold(line: &str, range: Range<usize>, styles: &mut Vec<Span>) {
    let at = range.start;
    for span in pairs(&line[range], "**") {
        styles.push((at + span.start..at + span.end, Paint::BOLD));
    }
}

/// Pair only exact runs of the mark, left to right within one line.
fn pairs(line: &str, mark: &'static str) -> impl Iterator<Item = Range<usize>> {
    let ch = mark.as_bytes()[0];
    let mut marks = line.match_indices(mark).filter_map(move |(i, _)| {
        let alone = line.as_bytes()[..i].last() != Some(&ch)
            && line.as_bytes().get(i + mark.len()) != Some(&ch);
        alone.then_some(i)
    });
    std::iter::from_fn(move || Some(marks.next()?..marks.next()? + mark.len()))
}

/// A folded row also has a margin and, if continued, a final backslash.
/// Paint only the source bytes. A span can continue onto the next row.
fn styled(
    mut row: Row,
    body: String,
    source: Range<usize>,
    more: bool,
    spans: &mut &[Span],
) -> Row {
    if spans
        .first()
        .is_none_or(|(span, _)| span.start >= source.end)
    {
        return row.with(Paint::PLAIN, body);
    }
    let margin = body.len() - source.len() - usize::from(more);
    let mut at = 0;
    while let Some((span, paint)) = spans.first() {
        if span.start >= source.end {
            break;
        }
        let start = margin + span.start.saturating_sub(source.start);
        let end = margin + (span.end.min(source.end) - source.start);
        row = row
            .with(Paint::PLAIN, &body[at..start])
            .with(*paint, &body[start..end]);
        at = end;
        if span.end > source.end {
            break;
        }
        *spans = &spans[1..];
    }
    row.with(Paint::PLAIN, &body[at..])
}

/// The exact ordered blocks submitted for one attempt. Never used to
/// assemble another prompt.
pub(crate) struct Handoff {
    id: String,
    to: String,
    summary: String,
    status: &'static str,
    context: Option<String>,
    message: String,
}

impl Handoff {
    pub(crate) fn new(
        id: &str,
        to: &str,
        context: Option<&str>,
        message: &str,
        edited: bool,
        categories: String,
    ) -> Self {
        let summary = match context {
            None => "message only".to_owned(),
            Some(text) if edited || categories.is_empty() => {
                let kind = if edited { "edited context" } else { "context" };
                format!("{kind} · {} characters", text.chars().count())
            }
            Some(_) => categories,
        };
        Self {
            id: id.to_owned(),
            to: on_one_line(to),
            summary,
            status: "pending",
            context: context.map(str::to_owned),
            message: message.to_owned(),
        }
    }

    pub(crate) fn finish(&mut self, received: Option<bool>) {
        self.status = match received {
            Some(true) => "received",
            Some(false) => "rejected",
            None => "unknown",
        };
    }

    fn heading(&self, view: &View, open: bool, room: usize) -> Row {
        let sign = if open { "▾ " } else { "▸ " };
        let end = format!(" · {}", self.status);
        let left = room.saturating_sub(width(sign) + width(&end) + width(" · "));
        let space = left.saturating_sub(7).max(4);
        let to = view.heading(&self.id, &self.to, space);
        let to = cut_at(&untabbed(&to, None), space);
        let summary = cut_at(&self.summary, left.saturating_sub(width(&to)));
        Row::of(Paint::BOLD, format!("{sign}{to} · {summary}{end}"))
    }

    fn expand(&self, rows: &mut Block, width: usize) {
        let mut i = 0;
        let mut quote = |heading: &str, text: &str| {
            rows.push((Passage::Text(i, 0), Row::of(Paint::BOLD, heading)));
            i += 1;
            // split retains a final empty line. Every continuation is quoted.
            for line in exact(text).split('\n') {
                let line = format!("{QUOTED}{}", untabbed(line, Some('→')));
                wrap_line(rows, &line, Tone::Plain, width, None, |at| {
                    Passage::Text(i, at)
                });
                i += 1;
            }
        };
        if let Some(context) = &self.context {
            quote("Context", context);
        }
        quote("Message", &self.message);
    }
}

impl ToolRow {
    fn title(&self, open: bool, room: usize) -> String {
        let state = format!("  ({})", self.state);
        let sign = if open { "▾ " } else { "▸ " };
        let command = if self.command { "$ " } else { "" };
        let label = if open {
            self.label.replace('\n', "\n  ")
        } else {
            let label = untabbed(&self.label.replace('\n', "\\n"), None);
            cut_at(
                &label,
                room.saturating_sub(width(sign) + command.len() + state.len()),
            )
        };
        format!("{sign}{command}{label}{state}")
    }

    fn line(&self, part: Part, i: usize, open: bool) -> Option<String> {
        match part {
            Part::Title => self
                .title(open, usize::MAX)
                .split('\n')
                .nth(i)
                .map(str::to_owned),
            Part::Diff(n) => self.changes.get(n)?.get(i).cloned(),
            Part::Output => self.output.get(i).cloned(),
            Part::Warning => Some(self.warning.as_ref()?.trim_start().to_owned()),
        }
    }

    fn draw(&self, rows: &mut Block, width: usize, paint: Paint, open: bool) {
        let title = self.title(open, width - 4);
        section(rows, Part::Title, &[title], Tone::Own, width, Some(paint));
        if open {
            for (n, change) in self.changes.iter().enumerate() {
                section(
                    rows,
                    Part::Diff(n),
                    change,
                    Tone::Change,
                    width,
                    Some(paint),
                );
            }
            section(
                rows,
                Part::Output,
                &self.output,
                Tone::Plain,
                width,
                Some(paint),
            );
        }
        // A warning belongs to Telmoni, even with the call folded.
        if let Some(line) = &self.warning {
            section(
                rows,
                Part::Warning,
                std::slice::from_ref(line),
                Tone::Warns,
                width,
                None,
            );
        }
    }
}

fn section(
    rows: &mut Block,
    part: Part,
    lines: &[String],
    tone: Tone,
    width: usize,
    bar: Option<Paint>,
) {
    for (i, line) in lines.iter().flat_map(|s| s.split('\n')).enumerate() {
        let line = if tone == Tone::Warns {
            line.trim_start()
        } else {
            line
        };
        wrap_line(rows, line, tone, width, bar, |at| {
            Passage::Part(part, i, at)
        });
    }
}

fn wrap(rows: &mut Block, text: &[(String, Tone)], width: usize, agent: Option<Paint>) {
    let lines = text
        .iter()
        .flat_map(|(line, tone)| line.split('\n').map(|s| (s, *tone)));
    for (i, (line, tone)) in lines.enumerate() {
        wrap_line(rows, line, tone, width, agent, |at| Passage::Text(i, at));
    }
}

fn wrap_line(
    rows: &mut Block,
    line: &str,
    tone: Tone,
    width: usize,
    bar: Option<Paint>,
    passage: impl Fn(usize) -> Passage,
) {
    let room = if bar.is_some() { width - 3 } else { width };
    let paint = tone.paint(line);
    let mark = (tone == Tone::Change).then_some('→');
    for (at, body) in folded_at(&untabbed(line, mark), room) {
        let prefix = bar.map_or_else(Row::default, |paint| Row::of(paint, BAR));
        rows.push((passage(at), prefix.with(paint, body)));
    }
}
