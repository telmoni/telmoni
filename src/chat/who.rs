//! Who is in the chat, as the screen shows it all the time: each agent and its
//! model, whom the next message goes to, and who may change files now.

use std::collections::HashMap;

use super::Chat;
use super::look::{Paint, Row, Tone};
use super::screen::Screen;
use crate::text::{cut_at, cut_to, printable, shortened, width};

/// What stands before whom the next message goes to, here and where that is
/// typed.
pub(super) const NEXT: &str = "› ";

/// One of the person's agents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Agent {
    pub(super) id: String,
    pub(super) name: String,
    /// What a line names it by.
    pub(super) reached: String,
    pub(super) model: Option<String>,
    /// How hard its model is to think, where that can be chosen.
    pub(super) effort: Option<String>,
    /// The modes it offers, each by its id and its name.
    pub(super) modes: Vec<(String, String)>,
    /// Its mode, and the place of that among those it offers.
    pub(super) mode: Option<(Option<usize>, String)>,
    /// Whether it did not say that it took the mode it was asked for.
    pub(super) unsure: bool,
    /// The number of its colour.
    pub(super) colour: usize,
    /// Whether another calls itself the same.
    pub(super) twin: bool,
    /// Whether the chat has started it.
    pub(super) joined: bool,
    /// Whether it is the one that may change files.
    pub(super) edits: bool,
    pub(super) reviews: bool,
}

/// The chat as it stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Who {
    /// The folder the chat is in, as the person would write it.
    pub(super) folder: String,
    pub(super) agents: Vec<Agent>,
    /// Those that were in the chat and are none of the person's any more.
    pub(super) gone: Vec<Agent>,
    /// The place of the one the next message goes to.
    pub(super) next: usize,
    /// Whether anything was said in the chat.
    pub(super) begun: bool,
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
    pub(super) fn next(&self) -> Option<&Agent> {
        self.agents.get(self.next)
    }

    pub(super) fn agent(&self, id: &str) -> Option<&Agent> {
        let mut all = self.agents.iter().chain(&self.gone);
        all.find(|agent| agent.id == id)
    }

    /// The colour of the agent `id`.
    pub(super) fn paint(&self, id: &str) -> Paint {
        let agent = self.agent(id);
        agent.map_or(Paint::PLAIN, |agent| Paint::agent(agent.colour))
    }

    /// The first row: this program and its version, the folder, and `status`.
    pub(super) fn header(&self, status: Row, room: usize) -> Row {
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
    pub(super) fn list(&self, room: usize) -> Row {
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
    pub(super) fn called(&self, agent: &Agent, room: usize) -> String {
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
    pub(super) fn another_mode(&self, picked: Option<&(String, String)>) -> Option<&str> {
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
    pub(super) fn foot(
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
    pub(super) fn starters(&self) -> Vec<(String, Tone)> {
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
fn apart(left: Row, right: Row, room: usize) -> Row {
    let gap = room.saturating_sub(left.width() + right.width());
    if right == Row::default() || gap < 2 {
        return left.cut(room);
    }
    left.with(Paint::PLAIN, " ".repeat(gap)).and(right)
}

impl Chat<'_> {
    /// Has the screen show who is here, as it stands now.
    pub(super) fn shows(&self, screen: &Screen<'_, '_>) {
        if let Some(live) = screen.live {
            live.stands(self.who());
        }
    }

    /// The number of each agent's colour: the one it had in the chat before, else
    /// the first that no other has.
    pub(super) fn colours(&self) -> HashMap<String, usize> {
        let mut colours = self.record.colours.clone();
        // ⚠ Whoever is first this time comes behind them: each has to get the same
        // whichever that is.
        let here = self.place.agents.iter().map(|(id, _)| id.as_str());
        let here = here.chain(std::iter::once(self.place.first));
        let seated = self.seats.iter().map(|seat| seat.id.as_str());
        let mut before: Vec<&str> = self.record.names.keys().map(String::as_str).collect();
        before.sort_unstable();
        for id in here.chain(seated).chain(before) {
            if !colours.contains_key(id) {
                let free = (0..).find(|colour| !colours.values().any(|had| had == colour));
                colours.insert(id.to_owned(), free.unwrap_or_default());
            }
        }
        colours
    }

    fn who(&self) -> Who {
        let next = self.goes.unwrap_or(self.current);
        let current = self.seat(next).ok().filter(|seat| !seat.stopped);
        let current = current.map_or(self.place.first, |seat| seat.id.as_str());
        let added = self.place.agents.iter();
        let mut ids: Vec<(&str, &str)> = added
            .map(|(id, name)| (id.as_str(), name.as_str()))
            .collect();
        let seated = self.seats.iter().map(|seat| seat.id.as_str());
        for id in std::iter::once(self.place.first).chain(seated) {
            if !ids.iter().any(|(known, _)| *known == id) {
                ids.push((id, id));
            }
        }
        let holder = self.folder.holder();
        let elsewhere = self.folder.is_elsewhere();
        let colours = self.colours();
        let mut agents: Vec<Agent> = Vec::new();
        for (id, name) in &ids {
            let seat = self
                .seats
                .iter()
                .find(|seat| seat.id == *id && !seat.stopped);
            let reviews = self.reviews(id);
            let known = self.record.names.get(*id);
            let models = seat.and_then(|seat| seat.models.as_ref());
            let modes = seat.and_then(|seat| seat.modes.as_ref());
            let chosen = |offer: &crate::acp::Offer| printable(offer.name(&offer.current));
            agents.push(Agent {
                id: (*id).to_owned(),
                name: match seat {
                    Some(seat) => seat.title.clone(),
                    // As it called itself when it was last here.
                    None => known.cloned().unwrap_or_else(|| printable(name)),
                },
                reached: printable(&self.reaching(id, None)),
                model: models.map(|(_, offer)| chosen(offer)),
                effort: seat.and_then(|seat| seat.effort.as_ref()).map(chosen),
                mode: modes.map(|modes| {
                    let of = |choice: &crate::acp::Choice| choice.id == modes.offer.current;
                    let place = modes.offer.choices.iter().position(of);
                    (place, chosen(&modes.offer))
                }),
                joined: seat.is_some(),
                // ⚠ While nobody holds the folder, whom the next message goes to
                // is who would.
                edits: match holder {
                    Some((of, reads)) => of == Some(*id) && !reads,
                    None => *id == current && !reviews && !elsewhere,
                },
                reviews,
                modes: modes.map_or_else(Vec::new, |modes| {
                    let choices = modes.offer.choices.iter();
                    let named = choices.map(|one| (one.id.clone(), printable(&one.name)));
                    named.collect()
                }),
                unsure: modes.is_some_and(|modes| !modes.is_confirmed()),
                colour: colours.get(*id).copied().unwrap_or_default(),
                twin: false,
            });
        }
        let known = self.record.names.iter();
        let mut gone: Vec<Agent> = known
            .filter(|(id, _)| !ids.iter().any(|(here, _)| here == id))
            .map(|(id, name)| Agent {
                id: id.clone(),
                name: name.clone(),
                reached: printable(id),
                colour: colours.get(id).copied().unwrap_or_default(),
                ..Agent::default()
            })
            .collect();
        gone.sort_by(|a, b| a.id.cmp(&b.id));
        // Two that call themselves the same are told apart, and two that ever did:
        // what they said then is signed so.
        let all = agents.iter().chain(&gone);
        let mut names: Vec<(String, String)> = all
            .map(|agent| (agent.id.clone(), agent.name.clone()))
            .collect();
        names.extend(self.record.called.iter().cloned());
        let twins = |id: &str| {
            let had = |id: &str, name: &str| names.iter().any(|(of, had)| of == id && had == name);
            names
                .iter()
                .any(|(other, name)| other != id && had(id, name))
        };
        for agent in agents.iter_mut().chain(&mut gone) {
            if twins(&agent.id) {
                agent.twin = true;
                agent.name = format!("{} ({})", agent.name, printable(&agent.id));
            }
        }
        Who {
            gone,
            folder: folder(self.place.cwd),
            next: ids.iter().position(|(id, _)| *id == current).unwrap_or(0),
            agents,
            begun: !self.record.entries.is_empty(),
        }
    }
}

/// `path` as a person would write it, behind a `~` where it is in their home.
fn folder(path: &std::path::Path) -> String {
    let home = std::env::home_dir().filter(|home| home.parent().is_some());
    let within = home.and_then(|home| path.strip_prefix(home).ok().map(ToOwned::to_owned));
    printable(&match within {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, model: &str) -> Agent {
        Agent {
            id: name.to_lowercase(),
            name: name.to_owned(),
            reached: name.to_lowercase(),
            model: Some(model.to_owned()),
            joined: true,
            ..Agent::default()
        }
    }

    fn three() -> Who {
        Who {
            folder: "~/work/some/project".to_owned(),
            agents: vec![
                Agent {
                    edits: true,
                    ..agent("Claude Code", "Opus")
                },
                agent("Codex", "GPT"),
                Agent {
                    joined: false,
                    model: None,
                    ..agent("Antigravity", "")
                },
            ],
            gone: Vec::new(),
            next: 1,
            begun: false,
        }
    }

    /// The list tells all there is room for. Whom the next message goes to and
    /// who may change files is told in any, by signs that need no colour.
    #[test]
    fn the_list_always_tells_who_is_next_and_who_edits() {
        let who = three();
        let all = "● Claude Code · Opus ✎ can edit   › Codex · GPT   ○ Antigravity";
        assert_eq!(who.list(80).to_string(), all);
        assert_eq!(
            who.list(64).to_string(),
            "● Claude Code ✎ can edit   › Codex · GPT   ○ Antigravity"
        );
        for room in 31..=100 {
            let row = who.list(room);
            assert!(row.width() <= room, "{room}: {row}");
            let row = row.to_string();
            let (before, next) = row.split_once("› ").unwrap();
            assert!(next.starts_with("Cod"), "{room}: {row}");
            assert!(
                before.starts_with("● Clau") && before.contains('✎'),
                "{room}: {row}"
            );
        }
    }

    /// Each row holds to the room there is, and shows the end of a long path.
    #[test]
    fn the_other_rows_hold_to_the_room_there_is() {
        let mut who = three();
        who.agents[1].effort = Some("High".to_owned());
        who.agents[1].mode = Some((Some(1), "Plan".to_owned()));
        who.agents[1].modes = ["Ask", "Plan"]
            .map(|name| (name.to_lowercase(), name.to_owned()))
            .into();
        let status = || Row::of(Paint::PLAIN, "● Working");
        let keys = ["Enter · send", "Ctrl-C · stop"];
        for room in 31..=120 {
            for row in [
                who.header(status(), room),
                who.foot("", None, &keys, room),
                who.foot("Read the question and answer again.", None, &keys, room),
            ] {
                assert!(row.width() <= room, "{room}: {row}");
            }
            let header = who.header(status(), room).to_string();
            assert!(header.starts_with("Telmoni ") && header.ends_with("● Working"));
            let foot = who.foot("", None, &keys, room).to_string();
            assert!(
                foot.starts_with("Plan") && foot.contains("GPT · High"),
                "{foot}"
            );
        }
        let waits = who.header(Row::of(Paint::WARNS, "? Waiting for approval"), 31);
        assert_eq!(waits.to_string(), "Telmoni  ? Waiting for approval");
        assert!(who.header(status(), 40).to_string().contains("  …/project"));
        let foot = who.foot("", None, &keys, 100).to_string();
        assert!(foot.ends_with("  Codex · GPT · High"), "{foot}");
        assert!(
            foot.starts_with("Plan   Shift+Tab · mode   Enter · send"),
            "{foot}"
        );
        // One that was picked and not taken yet, and one the agent took without a
        // word, are not told as the mode it is in.
        assert_eq!(who.another_mode(None), Some("ask"));
        let picked = ("codex".to_owned(), "ask".to_owned());
        assert_eq!(who.another_mode(Some(&picked)), Some("plan"));
        let foot = |who: &Who, picked| who.foot("", picked, &keys, 100).to_string();
        let shown = foot(&who, Some(&picked));
        assert!(shown.starts_with("Plan → Ask   Shift+Tab"), "{shown}");
        who.agents[1].unsure = true;
        let shown = foot(&who, None);
        assert!(shown.starts_with("Plan (not confirmed)   Shift"), "{shown}");
        let shown = foot(&who, Some(&picked));
        assert!(
            shown.starts_with("Plan (not confirmed) → Ask   "),
            "{shown}"
        );
        // Whatever it offers by then, and in which order.
        who.agents[1].modes.reverse();
        assert_eq!(foot(&who, Some(&picked)), shown);
        who.agents[1].modes.retain(|(id, _)| id != "ask");
        assert!(foot(&who, Some(&picked)).contains(" → ask   "));
        // From one that it does not offer it goes to the first.
        who.agents[1].mode = Some((None, "Own".to_owned()));
        assert_eq!(who.another_mode(None), Some("plan"));
        // A reviewer stays in the mode that it reviews in.
        who.agents[1].reviews = true;
        assert_eq!(who.another_mode(None), None);
        assert!(!who.foot("", None, &keys, 100).to_string().contains("Tab"));
    }

    /// Two that look the same once they are cut are told by what a line names
    /// them by, and a folder by the beginning of its name.
    #[test]
    fn what_is_cut_can_still_be_told_apart() {
        let mut who = three();
        who.agents.pop();
        let ids = ["team-assistant-one", "team-assistant-two"];
        for (agent, id) in who.agents.iter_mut().zip(ids) {
            agent.name = format!("Team Development Assistant ({id})");
            agent.reached = id.to_owned();
        }
        for room in 31..=44 {
            let row = who.list(room).to_string();
            assert!(row.contains("ne ✎   › ") && row.ends_with("wo"), "{row}");
        }
        for ids in [
            [
                "claude-code-us-enterprise",
                "claude-code-eu-enterprise",
                "claude-code-enterprise",
            ],
            ["work-claude-us", "home-claude-us", "home-claude-eu"],
            [
                "claude-platform-production",
                "claude-platform-development",
                "claude-data-development",
            ],
            ["a-long-name-of-one", "a-long-name-of-one-more", "x"],
            [
                "claude-prod-eu-enterprise",
                "claude-us-enterprise",
                "claude-prod-us-enterprise",
            ],
        ] {
            who.agents = three().agents;
            for (agent, id) in who.agents.iter_mut().zip(ids) {
                agent.name = format!("Claude Code ({id})");
                agent.reached = id.to_owned();
            }
            who.gone = vec![Agent {
                id: "gone".to_owned(),
                ..who.agents[0].clone()
            }];
            let mut whose = std::collections::BTreeMap::new();
            for room in 6..40 {
                let all = || who.agents.iter().chain(&who.gone);
                let names: Vec<String> = all().map(|agent| who.called(agent, room)).collect();
                // Nor is one called in this room what another is in any.
                for (at, name) in names.iter().enumerate() {
                    assert_eq!(*whose.entry(name.clone()).or_insert(at), at, "{name}");
                }
                let apart: std::collections::BTreeSet<_> = names.iter().collect();
                assert_eq!(apart.len(), names.len(), "{room}: {names:?}");
                assert!(
                    names.iter().all(|name| width(name) <= room && *name != "…"),
                    "{names:?}"
                );
            }
        }
        who.folder = "~/work/feature-branch-implement-incremental-parser".to_owned();
        let header = who.header(Row::of(Paint::PLAIN, "○ Ready"), 50).to_string();
        assert!(header.contains("  …/feature-branch-im"), "{header}");
    }

    /// Nothing is offered that the agents here have none of.
    #[test]
    fn only_what_can_be_done_is_offered() {
        let mut who = three();
        who.agents.truncate(1);
        who.next = 0;
        let starts = |who: &Who| {
            let lines = who.starters().into_iter().skip(1);
            lines.map(|(line, _)| line).collect::<Vec<_>>().join("\n")
        };
        assert!(starts(&who).starts_with("  /model   Pick its model\n  /help"));
        who.agents[0].model = None;
        assert_eq!(starts(&who), "  /help   Show every command");
        who.agents.push(agent("Two", ""));
        who.agents[1].model = None;
        assert!(starts(&who).contains("  Pick an agent\n"));
    }
}
