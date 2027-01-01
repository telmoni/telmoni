//! The chat as the screen shows it: what was said and done, and where in that the
//! person reads.

use std::collections::HashMap;
use std::rc::Rc;

use super::View;
use super::look::{Paint, Row, Tone};
use crate::text::{folded_at, untabbed, width};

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
    block: usize,
    row: Passage,
}

/// The first byte of the row in its logical line, before margins or fold marks.
/// A growing block can gain a different number of rows on either side of it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Passage {
    Gap,
    Heading,
    Text(usize, usize),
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
    pub(super) fn is_shown(&self) -> bool {
        match self {
            Self::Said { text, .. } => !text.is_empty(),
            _ => true,
        }
    }
}

impl View {
    /// The rows of the transcript that `room` rows show, from where the person
    /// reads once that has moved as far as was asked for.
    pub(super) fn transcript(&mut self, width: usize, room: usize, roomy: bool) -> Vec<Row> {
        let end = self.entries.len();
        let mut drawn = HashMap::new();
        let mut block = |at: usize| -> Rc<[(Passage, Row)]> {
            let rows = drawn.entry(at);
            Rc::clone(rows.or_insert_with(|| self.block(at, width, roomy).into()))
        };
        let (mut at, mut rows) = match self.place {
            None => (end, block(end).len()),
            Some(place) => {
                let block = block(place.block);
                (place.block, (place.row.at(&block) + 1).min(block.len()))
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
            shown.extend(
                block(above)[..left]
                    .iter()
                    .rev()
                    .take(room - shown.len())
                    .map(|(_, row)| row.clone()),
            );
            if shown.len() >= room || above == 0 {
                break;
            }
            above -= 1;
            left = block(above).len();
        }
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
        shown.drain(..shown.len().saturating_sub(room));
        let last = block(at);
        let newer = rows < last.len() || self.entries[at..].iter().any(Entry::is_shown);
        let row = rows.checked_sub(1).filter(|_| newer).map(|i| last[i].0);
        // Keep the original offset through successive resizes.
        self.place = row.map(|row| match self.place {
            Some(place)
                if self.moved == 0 && at == place.block && place.row.at(&last) == rows - 1 =>
            {
                place
            }
            _ => Place { block: at, row },
        });
        self.moved = 0;
        shown
    }

    /// The rows of one thing in the transcript, a blank one above it where it
    /// stands apart. The first is what to begin with, until something is said;
    /// each entry is one behind that.
    fn block(&self, at: usize, width: usize, roomy: bool) -> Block {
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
        let before = self.entries[..at].iter().rfind(|entry| entry.is_shown());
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
                rows.extend(words(text, width, None));
            }
            Entry::Said { by, name, text } => {
                let paint = self.who.paint(by);
                if apart {
                    let name = format!("{NAMED}{}", self.heading(by, name, width - 4));
                    heading(Row::of(paint.bold(), name));
                }
                rows.extend(words(text.trim_matches('\n'), width, Some(paint)));
            }
            Entry::Called { by, rows: called } => {
                let paint = self.who.paint(by);
                if apart {
                    let name = format!("{NAMED}{}", self.heading(by, "", width - 4));
                    heading(Row::of(paint.bold(), name));
                }
                wrap(&mut rows, called, width, Some(paint));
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
    for (i, line) in text.split('\n').enumerate() {
        for (at, body) in folded_at(&untabbed(line, None), width - 3) {
            let row = match agent {
                Some(paint) => Row::of(paint, BAR).with(Paint::PLAIN, body),
                None => Row::of(Paint::PLAIN, format!("  {body}")),
            };
            rows.push((Passage::Text(i, at), row));
        }
    }
    rows
}

/// Tool calls and notices. A warning inside a call is Telmoni's own.
fn wrap(rows: &mut Block, text: &[(String, Tone)], width: usize, agent: Option<Paint>) {
    let mut i = 0;
    for (line, tone) in text {
        let (line, bar) = match (agent, tone) {
            (Some(_), Tone::Warns) => (line.trim_start(), None),
            _ => (line.as_str(), agent),
        };
        let paint = tone.paint(line);
        let mark = (*tone == Tone::Change).then_some('→');
        let room = if bar.is_some() { width - 3 } else { width };
        for line in line.split('\n') {
            for (at, body) in folded_at(&untabbed(line, mark), room) {
                let prefix = bar.map_or_else(Row::default, |paint| Row::of(paint, BAR));
                rows.push((Passage::Text(i, at), prefix.with(paint, body)));
            }
            i += 1;
        }
    }
}
