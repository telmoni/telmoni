//! The rows that are always on the screen, above the chat and below it: each agent and its
//! model, whom the next message goes to, and who may change files now.

use super::look::{Paint, Row, Tone};
use crate::text::{cut_at, cut_to, printable, shortened, width};

/// What stands before whom the next message goes to, here and where that is
/// typed.
pub(crate) const NEXT: &str = "› ";

/// One of the person's agents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Agent {
    pub(crate) id: String,
    pub(crate) name: String,
    /// What a line names it by.
    pub(crate) reached: String,
    pub(crate) model: Option<String>,
    /// How hard its model is to think, where that can be chosen.
    pub(crate) effort: Option<String>,
    /// The modes it offers, each by its id and its name.
    pub(crate) modes: Vec<(String, String)>,
    /// Its mode, and the place of that among those it offers.
    pub(crate) mode: Option<(Option<usize>, String)>,
    /// Whether it did not say that it took the mode it was asked for.
    pub(crate) unsure: bool,
    /// The number of its colour.
    pub(crate) colour: usize,
    /// Whether another calls itself the same.
    pub(crate) twin: bool,
    /// Whether the chat has started it.
    pub(crate) joined: bool,
    /// Whether it is the one that may change files.
    pub(crate) edits: bool,
    pub(crate) reviews: bool,
}

impl Agent {
    /// How this agent signed its answer, with its ID for names it shared.
    pub(super) fn signed(&self, signature: &str) -> String {
        match signature {
            "" => self.name.clone(),
            signed if self.twin => format!("{signed} ({})", printable(&self.id)),
            signed => signed.to_owned(),
        }
    }
}

/// The chat as it stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Who {
    /// The folder the chat is in, as the person would write it.
    pub(crate) folder: String,
    pub(crate) agents: Vec<Agent>,
    /// Those that were in the chat and are none of the person's any more.
    pub(crate) gone: Vec<Agent>,
    /// The place of the one the next message goes to.
    pub(crate) next: usize,
    /// Whether anything was said in the chat.
    pub(crate) begun: bool,
}

/// How much of the list is told, where there is not room for all of it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Told {
    All,
    /// The model only of whom the next message goes to.
    OneModel,
    /// No agent that was not started, but how many there are.
    Joined,
    /// Whom the next message goes to and who may change files alone.
    Least,
}

impl Who {
    pub(crate) fn next(&self) -> Option<&Agent> {
        self.agents.get(self.next)
    }

    pub(crate) fn agent(&self, id: &str) -> Option<&Agent> {
        let mut all = self.agents.iter().chain(&self.gone);
        all.find(|agent| agent.id == id)
    }

    /// The colour of the agent `id`.
    pub(crate) fn paint(&self, id: &str) -> Paint {
        let agent = self.agent(id);
        agent.map_or(Paint::PLAIN, |agent| Paint::agent(agent.colour))
    }

    /// The first row: this program and its version, the folder, and `status`.
    pub(crate) fn header(&self, status: Row, room: usize) -> Row {
        let version = concat!("Telmoni ", env!("CARGO_PKG_VERSION"));
        // ⚠ That a question waits is told in any room.
        let version = match width(version) + status.width() + 2 <= room {
            true => version,
            false => "Telmoni",
        };
        let left = Row::of(Paint::BOLD, version);
        // The end of its path says most of a folder.
        let space = room.saturating_sub(left.width() + status.width() + 4);
        let folder = match width(&self.folder) {
            all if all <= space => self.folder.clone(),
            _ => {
                let parts = self.folder.match_indices('/').map(|(at, _)| at);
                let ends = parts.map(|at| format!("…{}", &self.folder[at..]));
                let last = ends.clone().next_back().unwrap_or_default();
                let mut ends = ends.filter(|end| width(end) <= space);
                // The beginning of its name, where there is room to tell one by.
                let some = || (space >= 10).then(|| shortened(&last, space));
                ends.next().or_else(some).unwrap_or_default()
            }
        };
        let left = match folder.as_str() {
            "" => left,
            folder => left.with(Paint::PLAIN, format!("  {folder}")),
        };
        apart(left, status, room)
    }

    /// The agents, each with what says how it stands. Whom the next message goes
    /// to, and who may change files, is there in any `room`.
    pub(crate) fn list(&self, room: usize) -> Row {
        let told = [Told::All, Told::OneModel, Told::Joined, Told::Least];
        let rows = told.map(|told| self.telling(told, usize::MAX));
        if let Some(row) = rows.into_iter().find(|row| row.width() <= room) {
            return row;
        }
        let names = (1..room).rev().map(|name| self.telling(Told::Least, name));
        let mut names = names.filter(|row| row.width() <= room);
        names.next().unwrap_or_default()
    }

    /// The agents, as much of them as `told`, each by no more than `name`
    /// columns of its name.
    fn telling(&self, told: Told, name: usize) -> Row {
        let mut row = Row::default();
        let mut left_out = 0;
        for (place, agent) in self.agents.iter().enumerate() {
            let next = place == self.next;
            let kept = match told {
                Told::All | Told::OneModel => true,
                Told::Joined => agent.joined || next || agent.edits,
                Told::Least => next || agent.edits,
            };
            if !kept {
                left_out += 1;
                continue;
            }
            let paint = Paint::agent(agent.colour);
            let (sign, paint) = match (next, agent.joined) {
                (true, _) => (NEXT, paint.bold()),
                (false, true) => ("● ", paint),
                (false, false) => ("○ ", paint),
            };
            let between = if row == Row::default() { "" } else { "   " };
            let called = self.called(agent, name);
            row = row
                .with(Paint::PLAIN, between)
                .with(paint, format!("{sign}{called}"));
            let models = told == Told::All || told == Told::OneModel && next;
            if let Some(model) = agent.model.as_ref().filter(|_| models) {
                row = row.with(Paint::PLAIN, format!(" · {model}"));
            }
            if agent.edits {
                let words = if name == usize::MAX {
                    " ✎ can edit"
                } else {
                    " ✎"
                };
                row = row.with(Paint::BOLD, words);
            } else if agent.reviews && told < Told::Least {
                row = row.with(Paint::PLAIN, " (reviews)");
            }
        }
        if left_out > 0 {
            row = row.with(Paint::PLAIN, format!("   +{left_out}"));
        }
        row
    }

    /// What `agent` is called in `room` columns. ⚠ Two are never called the same
    /// for want of room: each is then told by the part of what a line names it by
    /// that is its own, and where there is no room for that either, by its place.
    /// Nor is one as another is in a little more room: whose row has how much
    /// changes with whom the next message goes to.
    pub(crate) fn called(&self, agent: &Agent, room: usize) -> String {
        let all: Vec<&Agent> = self.agents.iter().chain(&self.gone).collect();
        let alone = |names: &[String], at: usize| {
            names.iter().filter(|name| **name == names[at]).count() == 1
        };
        let begins = |at: usize| cut_at(&all[at].name, room.min(8));
        let own = |at: usize| {
            let alike = (0..all.len()).filter(|other| *other != at && begins(*other) == begins(at));
            let alike: Vec<&str> = alike.map(|other| all[other].reached.as_str()).collect();
            between(&all[at].reached, &alike)
        };
        let mut names: Vec<String> = all.iter().map(|one| cut_at(&one.name, room)).collect();
        for numbered in [false, true] {
            let next = (0..all.len()).map(|at| match own(at) {
                _ if alone(&names, at) => names[at].clone(),
                part if !numbered && part == all[at].reached => cut_at(part, room),
                part if !numbered && !part.is_empty() => cut_at(&format!("…{part}"), room),
                _ if !numbered => names[at].clone(),
                _ => cut_at(&format!("{}:{}", at + 1, all[at].reached), room),
            });
            names = next.collect();
        }
        let at = all.iter().position(|one| one.id == agent.id);
        at.map_or_else(|| cut_at(&agent.name, room), |at| names.swap_remove(at))
    }

    /// The id of the mode behind the one the next agent is in, or behind the one
    /// that was `picked` and it is still to take.
    pub(crate) fn another_mode(&self, picked: Option<&(String, String)>) -> Option<&str> {
        let next = self.next().filter(|next| !next.reviews)?;
        let (now, _) = next.mode.as_ref()?;
        let place = |id: &String| next.modes.iter().position(|(of, _)| of == id);
        let picked = picked.filter(|(id, _)| *id == next.id);
        let now = picked.and_then(|(_, mode)| place(mode)).or(*now);
        let behind = now.and_then(|now| next.modes.get(now + 1));
        let (id, _) = behind.or_else(|| next.modes.first())?;
        Some(id)
    }

    /// The last row: `hint`, or the mode and the `keys` there are, and at its end
    /// whom the next message goes to, on which model and with what effort. Behind
    /// the mode is the one that was `picked` and that its agent is still to take.
    pub(crate) fn foot(
        &self,
        hint: &str,
        picked: Option<&(String, String)>,
        keys: &[&str],
        room: usize,
    ) -> Row {
        let next = self.next();
        let mode = next.and_then(|next| next.mode.as_ref());
        let mut left = match mode {
            _ if !hint.is_empty() => Row::of(Paint::BOLD, hint),
            Some((place, mode)) => Row::of(Paint::mode(*place).bold(), cut_to(mode, 24, "…")),
            None => Row::default(),
        };
        let picked = picked.zip(next).filter(|((id, _), next)| *id == next.id);
        if hint.is_empty() && mode.is_some() {
            // ⚠ It may still be in the one before, which can allow more.
            if next.is_some_and(|next| next.unsure) {
                left = left.with(Paint::WARNS, " (not confirmed)");
            }
            if let Some(((_, mode), next)) = picked {
                let place = next.modes.iter().position(|(id, _)| id == mode);
                let name = place.map_or(mode, |place| &next.modes[place].1);
                left = left
                    .with(Paint::PLAIN, " → ")
                    .with(Paint::mode(place).bold(), cut_to(&printable(name), 24, "…"));
            }
        }
        let paint = next.map_or(Paint::PLAIN, |next| Paint::agent(next.colour));
        let right = next.map_or_else(Row::default, |next| {
            let of = [&next.model, &next.effort].into_iter().flatten();
            let of: Vec<&str> = of.map(String::as_str).collect();
            let named = || Row::of(paint.bold(), next.name.as_str());
            let model = || Row::of(paint, of.join(" · "));
            let whole = match of.as_slice() {
                [] => named(),
                _ => named().with(Paint::PLAIN, " · ").and(model()),
            };
            let space = room.saturating_sub(left.width() + 2);
            let first = Row::of(paint, of.first().copied().unwrap_or_default());
            let tried = [whole, model(), first];
            let mut fits = tried.into_iter().filter(|row| row.width() <= space);
            fits.next().unwrap_or_default()
        });
        if hint.is_empty() {
            let changes = self.another_mode(None).map(|_| "Shift+Tab · mode");
            for key in changes.iter().chain(keys) {
                let gap = if left == Row::default() { "" } else { "   " };
                let more = left.clone().with(Paint::DIM, format!("{gap}{key}"));
                if more.width() + right.width() + 2 > room {
                    break;
                }
                left = more;
            }
        }
        apart(left, right, room)
    }

    /// What a chat with nothing in it yet can begin with.
    pub(crate) fn starters(&self) -> Vec<(String, Tone)> {
        let next = self.next();
        let mut starts = Vec::new();
        let picks = match (self.agents.len(), next.and_then(|next| next.model.as_ref())) {
            (0 | 1, None) => None,
            (0 | 1, Some(_)) => Some("Pick its model"),
            _ if self.agents.iter().any(|agent| agent.model.is_some()) => {
                Some("Pick an agent and its model")
            }
            _ => Some("Pick an agent"),
        };
        starts.extend(picks.map(|picks| ("/model".to_owned(), picks.to_owned())));
        if next.is_some_and(|next| next.mode.is_some() && !next.reviews) {
            starts.push(("/mode".to_owned(), "Pick how it works".to_owned()));
        }
        let mut others = (0..).zip(&self.agents).filter(|(at, _)| *at != self.next);
        if let Some((_, other)) = others.next() {
            let asks = format!("Ask {} instead", other.name);
            starts.push((format!("@{} <message>", other.reached), asks));
        }
        starts.push(("/help".to_owned(), "Show every command".to_owned()));
        let wide = starts.iter().map(|(start, _)| width(start)).max();
        let wide = wide.unwrap_or_default();
        let heading = "Type a message and press Enter, or start with:".to_owned();
        let lines = starts.iter().map(|(start, about)| {
            let gap = " ".repeat(wide - width(start) + 3);
            (format!("  {start}{gap}{about}"), Tone::Plain)
        });
        std::iter::once((heading, Tone::Own)).chain(lines).collect()
    }
}

/// What of `id` is between what it begins with and ends with as all the `others`
/// do.
fn between<'i>(id: &'i str, others: &[&str]) -> &'i str {
    let same = |a: &str, b: &str| a.chars().zip(b.chars()).take_while(|(a, b)| a == b).count();
    let back = |text: &str| text.chars().rev().collect::<String>();
    let begins = others.iter().map(|other| same(id, other)).min();
    let begins = begins.unwrap_or_default();
    let ends = others
        .iter()
        .map(|other| same(&back(id), &back(other)))
        .min();
    let long = id.chars().count();
    let ends = ends.unwrap_or_default().min(long - begins);
    let at = |count: usize| id.char_indices().nth(count).map_or(id.len(), |(at, _)| at);
    &id[at(begins)..at(long - ends)]
}

/// `left` and `right` at the two ends of a row of `room` columns.
pub(super) fn apart(left: Row, right: Row, room: usize) -> Row {
    let gap = room.saturating_sub(left.width() + right.width());
    if right == Row::default() || gap < 2 {
        return left.cut(room);
    }
    left.with(Paint::PLAIN, " ".repeat(gap)).and(right)
}
