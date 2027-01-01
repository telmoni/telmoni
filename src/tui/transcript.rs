//! The chat as the screen shows it: what was said and done, and where in that the
//! person reads.

use std::collections::HashMap;
use std::rc::Rc;

use super::View;
use super::look::{Paint, Row, Tone};
use crate::text::{folded, printable, untabbed, width};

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
    /// How many rows of that are seen or above, of how many it had.
    rows: usize,
    of: usize,
    width: usize,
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
