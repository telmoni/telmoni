//! What the chat keeps as standing whoever works in it: what is wanted, what
//! was settled or ruled out, what is done and what is left, each with the
//! message it came from. All of it is read again from the record as a chat is
//! reopened.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::names::as_name;
use crate::text::on_one_line;

/// The most a message can add at once.
const ADDED: usize = 12;

/// The most of a note that is shown where there is no room for all of it: with
/// room for the reason, which comes last. ⚠ Only shown: a note is all its line
/// says, and is known by that.
const LONGEST: usize = 500;
const SHORTENED: &str = " (shortened: the copy of the chat has it whole)";

/// What a note is, in the order they are told.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum About {
    Objective,
    Constraint,
    Decision,
    Rejected,
    Pinned,
    Question,
    Todo,
    Done,
}

impl About {
    pub(super) const ALL: [Self; 8] = [
        Self::Objective,
        Self::Constraint,
        Self::Decision,
        Self::Rejected,
        Self::Pinned,
        Self::Question,
        Self::Todo,
        Self::Done,
    ];

    /// What a line calls it by, in lower case: a command, or a message that
    /// puts this before what it says.
    fn called(self) -> &'static [&'static str] {
        match self {
            Self::Objective => &["objective", "current objective", "goal"],
            Self::Constraint => &["constraint", "constraints"],
            Self::Decision => &[
                "decision",
                "decisions",
                "decided",
                "agreed",
                "agreed decision",
                "agreed decisions",
                "correction",
                "corrections",
            ],
            Self::Rejected => &[
                "rejected",
                "ruled out",
                "rejected approach",
                "rejected approaches",
            ],
            Self::Pinned => &["pin", "pinned"],
            Self::Question => &["open question", "open questions", "question", "questions"],
            Self::Todo => &[
                "to do",
                "to-do",
                "todo",
                "todos",
                "task",
                "tasks",
                "next step",
                "next steps",
                "still to do",
                "remaining",
                "remaining work",
                "remaining task",
                "remaining tasks",
            ],
            Self::Done => &["done", "completed", "completed work"],
        }
    }

    /// The one that `label` is, however it is written.
    fn named(label: &str) -> Option<Self> {
        let label = label.trim().to_lowercase();
        Self::ALL
            .into_iter()
            .find(|about| about.called().contains(&&*label))
    }

    /// What it is, as a list heads it.
    pub(super) fn heading(self) -> &'static str {
        match self {
            Self::Objective => "Objective",
            Self::Constraint => "Constraints",
            Self::Decision => "Decisions",
            Self::Rejected => "Rejected",
            Self::Pinned => "Pinned",
            Self::Question => "Open questions",
            Self::Todo => "To do",
            Self::Done => "Done",
        }
    }

    /// What one of it is, before what that says.
    pub(super) fn one(self) -> &'static str {
        match self {
            Self::Objective => "objective",
            Self::Constraint => "constraint",
            Self::Decision => "decision",
            Self::Rejected => "rejected approach",
            Self::Pinned => "pinned instruction",
            Self::Question => "open question",
            Self::Todo => "to-do",
            Self::Done => "piece of completed work",
        }
    }
}

/// How a note stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Standing {
    Stands,
    /// The one with this number took its place. ⚠ It never stands again,
    /// whoever says the same once more.
    Replaced(usize),
    /// It was done, or answered, by the message with this number.
    Settled(usize),
    /// The person took it off.
    Dropped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Note {
    /// Its number, from one: another's never changes, whatever becomes of it.
    pub(super) id: usize,
    pub(super) about: About,
    /// What it says: nothing where it is the message `from` itself, whole.
    pub(super) text: String,
    /// A labelled reason, kept apart so changing it cannot revive an old decision.
    pub(super) why: Option<String>,
    /// The number of the message, or the change, that it came from.
    pub(super) from: Option<usize>,
    /// The developer named this message as the source of a decision.
    linked: bool,
    /// The number of the message by which it is kept.
    pub(super) kept: usize,
    /// When the current standing began. A mark can cite a much older edit.
    pub(super) since: usize,
    /// When the developer adopted the note, independently of when it was done.
    pub(super) confirmed: Option<usize>,
    /// The agent whose word it is, by its name: none where it is the
    /// person's, or they made it theirs.
    pub(super) by: Option<String>,
    /// The agent whose word it was before the person made it theirs.
    pub(super) proposed: Option<String>,
    /// The preceding step in this correction chain, if any.
    replaces: Option<usize>,
    pub(super) standing: Standing,
    /// The message by which an agent says that it is done, or answered, and
    /// that agent's name: ⚠ what is the person's stands until they say so.
    pub(super) claimed: Option<(usize, String)>,
}

impl Note {
    /// What an agent says has become of it, if any does, and the number of the
    /// message in which it does.
    pub(super) fn claim(&self) -> Option<(usize, String)> {
        let (number, by) = self.claimed.as_ref()?;
        let claim = format!("{}, says {} in #{number}", self.done(), as_name(by));
        Some((*number, claim))
    }

    /// What has become of it where it is over.
    pub(super) fn done(&self) -> &'static str {
        match self.about {
            About::Question => "answered",
            _ => "done",
        }
    }

    pub(super) fn can_finish(&self) -> bool {
        matches!(self.about, About::Objective | About::Question | About::Todo)
    }

    /// What it says, with any reasons it gives.
    pub(super) fn whole(&self) -> String {
        with_why(&self.text, self.why.as_deref())
    }

    /// Repeating a proposal without a reason confirms the original one.
    pub(super) fn new_reason(&self, why: Option<&str>) -> bool {
        why.is_some_and(|why| self.why.as_deref().is_none_or(|old| !alike(old, why)))
    }

    /// A copied hand-over can have the shortened form of an agent's note.
    pub(super) fn as_told(&self, whole: bool) -> String {
        let text = on_one_line(&self.whole());
        if !whole && text.chars().count() > LONGEST {
            return format!("{}{SHORTENED}", both_ends(&text));
        }
        text
    }

    /// A quote can lose its number and attribution. Only accept an excerpt
    /// that the chat could have made from this note, including its reason.
    fn says(&self, text: &str) -> bool {
        repeats(self.about, &self.text, self.why.as_deref(), text)
    }

    pub(super) fn stands(&self) -> bool {
        self.standing == Standing::Stands
    }

    /// Whether it is a message, whole, that is pinned.
    pub(super) fn is_message(&self) -> bool {
        self.about == About::Pinned && self.text.is_empty()
    }

    /// The number of the message it is from: the one that keeps it, where it
    /// names no other.
    pub(super) fn source(&self) -> usize {
        self.from.unwrap_or(self.kept)
    }

    fn came_from(&self, number: usize) -> bool {
        self.kept == number || self.linked && self.from == Some(number)
    }

    /// What it is called in a line: a pin, where it is a message that is pinned.
    pub(super) fn one(&self) -> &'static str {
        match self.is_message() {
            true => "pin",
            false => self.about.one(),
        }
    }

    /// Whether another took its place, or the person took it off.
    pub(super) fn put_aside(&self) -> bool {
        matches!(self.standing, Standing::Replaced(_) | Standing::Dropped)
    }
}

/// What the person does to a note there is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Deed {
    /// It is done, or answered.
    Done,
    /// It no longer stands.
    Drop,
    /// An agent's word is made the person's own.
    Keep,
}

/// What a line that follows `/note` asks for.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Asks<'l> {
    List,
    All,
    /// To keep something new.
    New(About, &'l str),
    /// To put something in the place of a note.
    Correct(usize, &'l str),
    /// To mark a note: as done by the message with that number, where one is
    /// named.
    Mark(usize, Deed, Option<usize>),
    Unclear,
}

impl<'l> Asks<'l> {
    pub(super) fn read(line: &'l str) -> Self {
        if line.is_empty() {
            return Self::List;
        }
        if line == "all" {
            return Self::All;
        }
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        let (number, rest) = line.split_at_checked(digits).unwrap_or_default();
        if let Ok(number) = number.parse() {
            // A missing pair of parentheses must not silently replace the task.
            // A colon still permits a literal correction such as "done #4".
            if let Some((action, source)) = rest.trim().split_once(char::is_whitespace)
                && matches!(action.to_ascii_lowercase().as_str(), "done" | "answered")
                && source.trim().starts_with('#')
                && message(source.trim()).is_some()
            {
                return Self::Unclear;
            }
            let rest = rest.trim_start().trim_start_matches([':', '=']).trim();
            // Only what is done names a message that did it.
            let (word, by) = sourced(rest);
            return match (word.to_lowercase().as_str(), by) {
                ("", _) => Self::Unclear,
                ("done" | "answered", by) => Self::Mark(number, Deed::Done, by),
                ("drop", None) => Self::Mark(number, Deed::Drop, None),
                ("keep", None) => Self::Mark(number, Deed::Keep, None),
                ("drop" | "keep", Some(_)) => Self::Unclear,
                _ => Self::Correct(number, rest),
            };
        }
        // Behind a colon anything may stand; without one, its first words say.
        let labelled = line.split_once(':');
        let labelled = labelled.and_then(|(label, rest)| Some((About::named(label)?, rest)));
        let (about, rest) = match labelled {
            Some(found) => found,
            None => {
                let ends = line.match_indices(' ').map(|(at, _)| at).take(3);
                let split = ends.filter_map(|at| line.split_at_checked(at));
                let named = split.filter_map(|(label, rest)| Some((About::named(label)?, rest)));
                match named.last() {
                    Some(found) => found,
                    None => return Self::Unclear,
                }
            }
        };
        match rest.trim() {
            "" => Self::Unclear,
            rest => Self::New(about, rest),
        }
    }
}

/// `text` without the number of a message it ends in, as `(#4)`; and that
/// number. ⚠ Nothing else is one: `issue #4` is what the note says.
pub(super) fn sourced(text: &str) -> (&str, Option<usize>) {
    let text = text.trim();
    let found = text.strip_suffix(')').and_then(|bare| {
        let (said, number) = bare.rsplit_once("(#")?;
        let number = number.parse().ok()?;
        let apart = said.is_empty() || said.ends_with(char::is_whitespace);
        apart.then(|| (said.trim_end(), Some(number)))
    });
    found.unwrap_or((text, None))
}

/// The number of a message, as `4` or `#4`.
pub(super) fn message(word: &str) -> Option<usize> {
    let word = word.trim();
    word.strip_prefix('#').unwrap_or(word).parse().ok()
}

/// Whether something was said before, as [`Notes::said`] finds.
pub(super) enum Said<'n> {
    /// By none of the notes there are.
    Never,
    /// By this one, which stands.
    Stands(&'n Note),
    /// By this one, which was put aside: and what stands in its place now, if
    /// anything does.
    Aside(&'n Note, Option<&'n Note>),
    /// By one that is done, or answered.
    Over(&'n Note),
}

/// All that the chat keeps, by when it came to.
#[derive(Default)]
pub(super) struct Notes {
    all: Vec<Note>,
    /// What a note announcement depends on, including later marks on the note.
    sources: BTreeMap<usize, usize>,
    /// The number of the last message by which any of them changed.
    pub(super) changed: usize,
    /// The messages that said again what a note says, by their numbers, each
    /// with the number of that note: whether it stood then or not.
    again: Vec<(usize, usize)>,
    /// An agent suggested changing a developer's note in this message.
    proposed: Vec<(usize, usize)>,
}

impl Notes {
    pub(super) fn source_of(&self, number: usize) -> Option<usize> {
        self.sources.get(&number).copied()
    }

    pub(super) fn all(&self) -> &[Note] {
        &self.all
    }

    pub(super) fn get(&self, id: usize) -> Option<&Note> {
        self.all.get(id.checked_sub(1)?)
    }

    /// The number the next one gets.
    pub(super) fn next(&self) -> usize {
        self.all.len() + 1
    }

    /// What `note` took the place of, and what that had: the last one first.
    pub(super) fn before<'n>(&'n self, note: &Note) -> Vec<&'n Note> {
        let preceding = |n: &Note| n.replaces.and_then(|id| self.get(id));
        std::iter::successors(preceding(note), |old| preceding(old)).collect()
    }

    /// Takes in a line of the chat's record, as it is written or read again:
    /// the message `number`, which the agent called `by` wrote, or the person.
    pub(super) fn heed(&mut self, row: &Value, number: usize, by: Option<&str>) {
        if row.get("undo").or_else(|| row.get("redo")).is_some() {
            // A completed task may have lost some of its changes, or got them back.
            self.changed = number;
        }
        if let Some(new) = row.get("note").and_then(|new| Kept::deserialize(new).ok()) {
            if let Some(from) = new.from.filter(|from| (1..number).contains(from)) {
                self.sources.insert(number, from);
            }
            // Explicit pins and notes have no labelled message to carry this warning.
            if let Some(old) = self.aside_as_another(new.about, explained(new.about, &new.text).0) {
                self.again.push((number, old.id));
            }
            self.add(new, number, None);
        }
        let kept = row.get("kept").and_then(Value::as_array);
        // A record of before holds a long line shortened: its message has it.
        let mut said = row.get("text").and_then(Value::as_str).map(labelled);
        // Reassert the developer's decision even when the only news is
        // a suggestion to change it. This also covers older records.
        if by.is_some() {
            for line in said.iter().flatten() {
                if let Some(note) = line.note.and_then(|id| self.get(id))
                    && note.stands()
                    && note.by.is_none()
                    && note.about == line.about
                    && line.about != About::Objective
                    && (!note.says(&line.text) || note.new_reason(line.why.as_deref()))
                {
                    self.proposed.push((number, note.id));
                    self.changed = number;
                }
            }
        }
        for new in kept.into_iter().flatten() {
            if let Ok(mut new) = Kept::deserialize(new) {
                if let Some(line) = said.as_mut().and_then(|said| whole_of(&new, said)) {
                    new.text = line.text;
                    new.why = new.why.or(line.why);
                }
                self.add(new, number, by);
            }
        }
        let ids = |key: &str| -> Vec<u64> {
            let all = row.get(key).and_then(Value::as_array);
            all.into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .collect()
        };
        for id in ids("settled") {
            self.mark(id, Deed::Done, number, number);
        }
        for id in ids("confirmed") {
            self.mark(id, Deed::Keep, number, number);
        }
        for id in ids("again").into_iter().chain(ids("echoed")) {
            if let Some(id) = self.numbered(id).map(|note| note.id) {
                self.again.push((number, id));
            }
        }
        for id in ids("claimed") {
            if let Some(note) = self.numbered(id) {
                note.claimed = by.map(|by| (number, by.to_owned()));
                self.changed = number;
            }
        }
        if let Some(marked) = row.get("marked")
            && let Some(id) = marked.get("id").and_then(Value::as_u64)
            && let Some(deed) = marked
                .get("as")
                .and_then(|deed| Deed::deserialize(deed).ok())
        {
            if let Ok(id) = usize::try_from(id)
                && let Some(note) = self.get(id)
                && note.kept < number
            {
                self.sources.insert(number, note.kept);
            }
            // ⚠ Only a message there was before it: a record can be damaged.
            let by = marked.get("by").and_then(Value::as_u64);
            let by = by.and_then(|by| usize::try_from(by).ok());
            let by = by.filter(|by| (1..number).contains(by));
            self.mark(id, deed, number, by.unwrap_or(number));
        }
    }

    fn add(&mut self, mut new: Kept, number: usize, by: Option<&str>) {
        // ⚠ The line of one before it can be damaged: the others keep their
        // numbers. One further off is of no record this wrote.
        if !(self.next()..=self.next() + ADDED).contains(&new.id) {
            return;
        }
        while self.next() < new.id {
            self.all.push(Note {
                id: self.next(),
                about: About::Pinned,
                text: String::new(),
                why: None,
                from: None,
                linked: false,
                kept: number,
                since: number,
                confirmed: None,
                proposed: None,
                by: None,
                replaces: None,
                standing: Standing::Dropped,
                claimed: None,
            });
        }
        let mut replaced = new.replaces;
        // Older records could give two corrections in one message the same
        // predecessor. Never redirect a stale number from a different turn.
        if let Some(old) = replaced.and_then(|id| self.get(id))
            && let Some(now) = self.in_place_of(old)
            && now.kept == number
            && now.about == new.about
        {
            replaced = Some(now.id);
        }
        // There is one objective at a time, the person's before an agent's.
        if new.about == About::Objective && by.is_none() {
            let mut standing = self.all.iter().filter(|note| note.stands());
            let before = standing.find(|note| note.about == About::Objective);
            replaced = replaced.or(before.map(|note| note.id));
        }
        let replaces = replaced
            .and_then(|id| self.all.get_mut(id.checked_sub(1)?))
            .filter(|note| note.stands())
            .map(|note| {
                note.standing = Standing::Replaced(new.id);
                note.since = number;
                note.id
            });
        // Older records kept the hand-over's inline reason as part of the text.
        if new.why.is_none()
            && let (text, Some(why)) = explained(new.about, &new.text)
        {
            new.why = Some(why.to_owned());
            new.text.truncate(text.len());
        }
        self.all.push(Note {
            id: new.id,
            about: new.about,
            text: new.text,
            why: new.why,
            from: new.from.or(by.map(|_| number)),
            linked: new.linked,
            kept: number,
            since: number,
            confirmed: None,
            proposed: None,
            by: by.map(str::to_owned),
            replaces,
            standing: Standing::Stands,
            claimed: None,
        });
        self.changed = number;
    }

    /// The note with the number `id` of a record.
    fn numbered(&mut self, id: u64) -> Option<&mut Note> {
        let id = usize::try_from(id).ok()?;
        self.all.get_mut(id.checked_sub(1)?)
    }

    /// Whether a note `about` the same said `text` before, for the same reason
    /// or another, and what became of it: one that stands before any other,
    /// then the last.
    pub(super) fn said(&self, about: About, text: &str) -> Said<'_> {
        let same = |note: &&Note| note.about == about && note.says(text);
        let mut same = self.all.iter().rev().filter(same).peekable();
        let last = same.peek().copied();
        let Some(note) = same
            .find(|note| note.stands())
            .or(last)
            .or_else(|| self.copied(about, text))
        else {
            return Said::Never;
        };
        match note.standing {
            Standing::Stands => Said::Stands(note),
            Standing::Settled(_) => Said::Over(note),
            Standing::Replaced(_) | Standing::Dropped => Said::Aside(note, self.in_place_of(note)),
        }
    }

    /// What stands in the place of `note`, and of what took that, if anything
    /// does. What takes a place has a later number: this ends.
    pub(super) fn in_place_of(&self, note: &Note) -> Option<&Note> {
        let Standing::Replaced(by) = note.standing else {
            return None;
        };
        let mut now = self.get(by)?;
        while let Standing::Replaced(by) = now.standing {
            now = self.get(by)?;
        }
        now.stands().then_some(now)
    }

    /// The pin of the message `number`, whole, that was made last.
    pub(super) fn pin_of(&self, number: usize) -> Option<&Note> {
        let mut pins = self.all.iter().rev();
        pins.find(|note| note.is_message() && note.from == Some(number))
    }

    /// What the message `number` kept that was put aside since; then what it
    /// said again though that no longer stood: those are `true`. Each with what
    /// stands in its place now, if anything does. ⚠ Not with what took its
    /// place first: corrected in turn, that would read as what holds.
    /// A pin's removal can itself be excluded from the history.
    pub(super) fn gone_of(&self, number: usize) -> impl Iterator<Item = Gone<'_>> {
        let kept = self.all.iter().filter(move |note| {
            note.put_aside()
                && (!note.is_message() || note.from.is_some())
                && note.came_from(number)
        });
        let kept = kept.map(|note| (note, self.in_place_of(note), false));
        let again = self.again.iter().filter(move |(said, _)| *said == number);
        let again = again.filter_map(|(_, id)| self.get(*id));
        let again = again.filter(|note| note.put_aside());
        kept.chain(again.map(|note| (note, self.in_place_of(note), true)))
    }

    pub(super) fn proposals(&self, number: usize) -> impl Iterator<Item = &Note> {
        self.proposed
            .iter()
            .filter(move |(said, _)| *said == number)
            .filter_map(|(_, id)| self.get(*id))
    }

    /// Either the pin or the decision may come first. Match only pairs
    /// involving a new note, while the original words are still available.
    pub(super) fn link_pins<'a>(
        &mut self,
        start: usize,
        message: impl Fn(usize) -> Option<&'a str>,
    ) {
        let new = &self.all[start..];
        let decisions = new.iter().filter(|n| n.about == About::Decision);
        let check = if decisions.clone().next().is_some() {
            &self.all[..]
        } else {
            new
        };
        for pin in check
            .iter()
            .filter(|n| n.about == About::Pinned && n.stands())
        {
            let (number, text) = if pin.is_message() {
                let Some(text) = message(pin.source()) else {
                    continue;
                };
                (pin.source(), text)
            } else {
                (pin.kept, pin.text.as_str())
            };
            let text = decision_in(text);
            let matched = if pin.id <= start {
                decisions.clone().find(|note| note.says(text))
            } else {
                match self.said(About::Decision, text) {
                    Said::Stands(note) | Said::Aside(note, _) => Some(note),
                    _ => None,
                }
            };
            if let Some(old) = matched
                && !old.came_from(number)
                && !self.again.contains(&(number, old.id))
            {
                self.again.push((number, old.id));
            }
        }
    }

    /// The last note of another kind than `about` that said `text` and was
    /// put aside, where none of its kind says that now.
    pub(super) fn aside_as_another(&self, about: About, text: &str) -> Option<&Note> {
        let text = if about == About::Pinned {
            decision_in(text)
        } else {
            text
        };
        let others = About::ALL.into_iter().filter(|other| *other != about);
        let aside = others.filter_map(|other| match self.said(other, text) {
            Said::Aside(old, _) => Some(old),
            _ => None,
        });
        aside.max_by_key(|old| old.id)
    }

    fn mark(&mut self, id: u64, deed: Deed, number: usize, by: usize) {
        let Some(note) = self.numbered(id) else {
            return;
        };
        match deed {
            Deed::Done => note.standing = Standing::Settled(by),
            Deed::Drop => note.standing = Standing::Dropped,
            Deed::Keep => {
                if let Some(by) = note.by.take() {
                    (note.proposed, note.confirmed) = (Some(by), Some(number));
                }
            }
        }
        if deed != Deed::Keep {
            note.since = number;
        }
        self.changed = number;
    }

    /// What `said`, of an agent's or the `person`'s own, adds to a line of the
    /// record: what it labels itself and the chat does not keep yet; and the
    /// to-dos it says are done. ⚠ What no longer stands is not kept once more
    /// because somebody repeats it; and of what the person keeps no agent says
    /// that it is done, nor puts anything in its place: the numbers of those
    /// are told.
    pub(super) fn found(&self, said: &str, person: bool) -> Found {
        self.reported(said, person, &|_| false)
    }

    /// Keep the original evidence across repeats unless this turn reworked
    /// what was undone from that message.
    pub(super) fn reported(
        &self,
        said: &str,
        person: bool,
        reworked: &dyn Fn(usize) -> bool,
    ) -> Found {
        let mut found = Found::default();
        for line in labelled(said) {
            let Labelled {
                about,
                answer,
                note,
                text,
                why,
                ..
            } = line;
            let reason = why.as_deref();
            // An agent does not say what the chat is for.
            if !person && about == About::Objective {
                continue;
            }
            // A list copied from the hand-over already has note and message numbers.
            if note.is_none()
                && let Some(old) = self.copied(about, &text)
            {
                if old.put_aside() || found.latest(old.id) != old.id {
                    found.says_again(old);
                } else if old.stands() {
                    found.said_again(old, person);
                }
                continue;
            }
            let named = note.and_then(|id| self.get(id));
            if about == About::Done && note.is_some() {
                // A bad number must never resolve a different item by its wording.
                if let Some(old) = named
                    && old.can_finish()
                    && (!answer || old.about == About::Question)
                {
                    if old.put_aside() {
                        found.says_again(old);
                    } else {
                        found.over(old, person, reworked);
                    }
                }
                continue;
            }
            if let Some(old) = named
                && !old.stands()
                && old.about == about
            {
                if old.put_aside() {
                    found.says_again(old);
                }
                continue;
            }
            let named = named.filter(|note| note.about == about);
            if let Some(note) = named {
                if found.latest(note.id) == note.id && note.says(&text) && !note.new_reason(reason)
                {
                    found.said_again(note, person);
                    continue;
                }
                if !person && note.by.is_none() {
                    if let Said::Aside(old, _) = self.said(about, &text) {
                        found.says_again(old);
                    }
                    found.proposed.push((note.id, with_why(&text, reason)));
                    continue;
                }
            }
            if about == About::Done {
                // A checklist can introduce and finish a task in one reply.
                let kind = if answer { About::Question } else { About::Todo };
                if let Some(item) = found
                    .kept
                    .iter()
                    .find(|one| one.about == kind && alike(&one.text, &text))
                {
                    found.settle(item.id);
                    continue;
                }
                if let Said::Stands(item) | Said::Over(item) = self.said(kind, &text) {
                    found.over(item, person, reworked);
                    continue;
                }
            }
            let target = named.map(|old| old.id).or_else(|| {
                note.filter(|id| {
                    found
                        .kept
                        .iter()
                        .any(|one| one.id == *id && one.about == about)
                })
            });
            let mut replaces = target.map(|id| found.latest(id));
            // Read earlier lines as already in force. Only an explicit correction
            // of this chain can bring a superseded value back.
            if let Some(at) = found.kept.iter().rposition(|one| {
                one.about == about && repeats(about, &one.text, one.why.as_deref(), &text)
            }) {
                let id = found.kept[at].id;
                if let Some(target) = replaces
                    && found.latest(id) == id
                {
                    found.link(at, target);
                    replaces = Some(found.latest(target));
                }
                let latest = found.latest(id);
                let revised = replaces == Some(id)
                    && reason.is_some_and(|why| {
                        found.kept[at]
                            .why
                            .as_deref()
                            .is_some_and(|old| !alike(old, why))
                    });
                if latest == id && !revised {
                    if found.kept[at].why.is_none() {
                        found.kept[at].why = why;
                    }
                    continue;
                }
                if replaces != Some(latest) {
                    if !found.again.contains(&id) {
                        found.again.push(id);
                    }
                    continue;
                }
            }
            match self.said(about, &text) {
                Said::Stands(old) if found.latest(old.id) != old.id => {
                    if replaces != Some(found.latest(old.id)) {
                        found.says_again(old);
                        continue;
                    }
                }
                // A developer giving a different reason is revising the note.
                // Keep the new source so exclusions apply to the right words.
                Said::Stands(old)
                    if person
                        && old.new_reason(reason)
                        && replaces.is_none_or(|id| id == old.id) =>
                {
                    replaces = Some(old.id);
                }
                Said::Stands(note) if about == About::Done && reworked(note.source()) => {
                    found.settle(note.id);
                    continue;
                }
                Said::Stands(note) => {
                    found.said_again(note, person);
                    continue;
                }
                // Put back by the one that took its place, it is said anew.
                Said::Aside(old, now)
                    if now.is_none() || now.map(|now| found.latest(now.id)) != replaces =>
                {
                    found.says_again(old);
                    continue;
                }
                // What an agent says is done stays so until the person says.
                Said::Over(note) if about == About::Done => {
                    found.over(note, person, reworked);
                    continue;
                }
                Said::Over(_) if !person => continue,
                Said::Never | Said::Aside(..) | Said::Over(_) => {}
            }
            // What was put aside as something else still needs a warning.
            if let Some(old) = self.aside_as_another(about, &text) {
                found.says_again(old);
            }
            found.kept.push(Kept {
                id: self.next() + found.kept.len(),
                about,
                text,
                why,
                from: None,
                linked: false,
                replaces,
            });
        }
        found
    }

    fn copied(&self, about: About, text: &str) -> Option<&Note> {
        let text = unquoted(text);
        let text = text
            .strip_prefix("- ")
            .or_else(|| text.strip_prefix("It took the place of "))
            .unwrap_or(text);
        let (label, body) = text.split_once(": ")?;
        let (label, source) = match label.strip_suffix(')').and_then(|s| s.rsplit_once("(#")) {
            Some((label, source)) => (
                label.trim_end(),
                Some(source.split(',').next()?.parse::<usize>().ok()?),
            ),
            None => (label, None),
        };
        let id = label.split_once(", said by ").map_or(label, |(id, _)| id);
        let note = match id.parse() {
            Ok(id) => self.get(id)?,
            // An attribution alone can refer to several notes from one reply.
            Err(_) => {
                let source = source?;
                return self.all.iter().find(|note| {
                    note.about == about
                        && note.source() == source
                        && (label.is_empty()
                            || note.by.as_deref().is_some_and(|by| as_name(by) == label))
                        && note.says(body)
                });
            }
        };
        if note.about != about || source.is_some_and(|source| note.source() != source) {
            return None;
        }
        // A copied line can include the status Telmoni appended to the text.
        let matches = |said: &str| {
            body.strip_prefix(said).is_some_and(|rest| {
                rest.is_empty()
                    || note.claim().is_some_and(|(_, claim)| {
                        rest.starts_with(&format!(" ({claim}")) && rest.ends_with(')')
                    })
                    || about == About::Done
                        && rest.starts_with("; ")
                        && rest.ends_with("file changes undone, check the work")
            })
        };
        (note.says(body) || matches(&note.whole()) || matches(&note.as_told(false))).then_some(note)
    }
}

/// A note that no longer stands, what stands in its place, and whether a
/// message only said it again.
pub(super) type Gone<'n> = (&'n Note, Option<&'n Note>, bool);

/// What a message adds to what is kept.
#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Found {
    pub(super) kept: Vec<Kept>,
    /// The to-dos that are done by it.
    pub(super) settled: Vec<usize>,
    /// Those of the person's that it, an agent's, says are.
    pub(super) claimed: Vec<usize>,
    /// What an agent said and it, the person's, says too.
    pub(super) confirmed: Vec<usize>,
    /// What it says again though that no longer stands.
    pub(super) again: Vec<usize>,
    /// What it says as others did before it, and which stands.
    pub(super) echoed: Vec<usize>,
    /// What it, an agent's, would put in the place of what the person keeps:
    /// the number of that, and the text.
    pub(super) proposed: Vec<(usize, String)>,
}

impl Found {
    /// Follow only the corrections in this message, in order.
    fn latest(&self, mut id: usize) -> usize {
        for prior in &self.kept {
            if prior.replaces == Some(id) {
                id = prior.id;
            }
        }
        id
    }

    /// A later numbered line can supply the target of an unnumbered one.
    /// Keep intervening corrections in the order the writer gave them.
    fn link(&mut self, at: usize, mut target: usize) {
        let (early, later) = self.kept.split_at_mut(at + 1);
        let first = &mut early[at];
        if first.replaces.is_some() || first.id == target {
            return;
        }
        for step in later.iter_mut().rev() {
            if step.id != target {
                continue;
            }
            match step.replaces {
                Some(previous) if previous > first.id => target = previous,
                _ => {
                    first.replaces = step.replaces.replace(first.id);
                    return;
                }
            }
        }
        if target < first.id {
            first.replaces = Some(target);
        }
    }

    fn settle(&mut self, id: usize) {
        if !self.settled.contains(&id) {
            self.settled.push(id);
        }
    }

    /// Takes in that the message says `note` is done: an agent's word, where it
    /// is not the `person`'s, for what those keep.
    fn over(&mut self, note: &Note, person: bool, reworked: &dyn Fn(usize) -> bool) {
        if let Standing::Settled(by) = note.standing {
            if reworked(by) {
                self.settle(note.id);
            }
        } else if person || note.by.is_some() {
            self.settle(note.id);
        } else if !self.claimed.contains(&note.id)
            && note.claimed.as_ref().is_none_or(|(by, _)| reworked(*by))
        {
            self.claimed.push(note.id);
        }
    }

    /// Takes in that the message says what `note` does, which stands: an
    /// agent's becomes the `person`'s where it is theirs.
    fn said_again(&mut self, note: &Note, person: bool) {
        if person && note.by.is_some() && !self.confirmed.contains(&note.id) {
            self.confirmed.push(note.id);
        }
        if !self.echoed.contains(&note.id) {
            self.echoed.push(note.id);
        }
    }

    /// Takes in that the message says what `old` did, which no longer stands.
    fn says_again(&mut self, old: &Note) {
        if !self.again.contains(&old.id) {
            self.again.push(old.id);
        }
    }
}

/// A note as the record has it.
#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Kept {
    pub(super) id: usize,
    pub(super) about: About,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) from: Option<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) linked: bool,
    /// The one it takes the place of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) replaces: Option<usize>,
}

/// The line of the record that marks the note `id`: as done by the message
/// `by`, where one is named.
pub(super) fn marked(id: usize, deed: Deed, by: Option<usize>) -> Value {
    match by {
        Some(by) => json!({ "id": id, "as": deed, "by": by }),
        None => json!({ "id": id, "as": deed }),
    }
}

/// The parenthesized reason used in hand-overs and accepted by /note.
/// Keep ordinary parentheses in the decision, including those in code.
pub(super) fn explained(about: About, text: &str) -> (&str, Option<&str>) {
    // Pinned instructions stay verbatim.
    if about == About::Pinned {
        return (text, None);
    }
    let Some(inner) = sentence(text).strip_suffix(')') else {
        return (text, None);
    };
    let mut depth = 0;
    for (at, c) in inner.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' if depth > 0 => depth -= 1,
            '(' => {
                let body = inner[..at].trim_end();
                if !body.is_empty()
                    && body.len() < at
                    && let Some((label, why)) = inner[at + 1..].split_once(':')
                    && reason_label(label)
                    && !why.trim().is_empty()
                {
                    return (body, Some(why.trim()));
                }
                break;
            }
            _ => {}
        }
    }
    (text, None)
}

/// Keep a pin verbatim but compare the decision it quotes.
fn decision_in(text: &str) -> &str {
    let body = match label(&Bare::of(text)) {
        Some((About::Decision, _, body, _)) => body,
        _ => text,
    };
    explained(About::Decision, body).0
}

fn sentence(text: &str) -> &str {
    text.trim_end_matches(['.', '!', '?', ',', ';']).trim_end()
}

/// A quotation can surround the whole row or only the words after its label.
fn unquoted(text: &str) -> &str {
    let (open, close) = match text.chars().next() {
        Some('“') => ('“', '”'),
        Some('‘') => ('‘', '’'),
        Some(mark @ ('"' | '\'' | '`')) => (mark, mark),
        _ => return text,
    };
    sentence(text)
        .strip_prefix(open)
        .and_then(|inner| inner.strip_suffix(close))
        .map_or(text, str::trim)
}

/// Compare a quotation with the same part of the note as the hand-over showed.
fn repeats(about: About, original: &str, why: Option<&str>, text: &str) -> bool {
    if alike(original, text) {
        return true;
    }
    let quoted = unquoted(text);
    let body = sentence(quoted).strip_suffix(SHORTENED).unwrap_or(quoted);
    if !body.contains(" … ") && !body.ends_with('…') {
        return quoted != text && alike(original, explained(about, quoted).0);
    }
    let whole = on_one_line(&with_why(original, why));
    if whole.chars().count() <= LONGEST {
        return false;
    }
    prefix_of(&whole, body)
        || alike(
            explained(about, &both_ends(&whole)).0,
            explained(about, body).0,
        )
}

/// `text` with the reason `why`, where one was given.
fn with_why(text: &str, why: Option<&str>) -> String {
    match why {
        Some(why) => format!("{text} (reason: {why})"),
        None => text.to_owned(),
    }
}

/// Whether two notes say the same, whatever their case, the space between
/// their words and the marks a sentence or a quote puts around one. ⚠ A sign
/// that is part of a word is part of what is said: C# is not C++.
fn alike(one: &str, other: &str) -> bool {
    fn word(text: &str) -> &str {
        let opens = ['(', '[', '"', '\'', '`', '“', '‘'];
        let closes = [
            '.', ',', ';', ':', '!', '?', ')', ']', '"', '\'', '`', '”', '’',
        ];
        let text = unmarked(text);
        let bare = text.trim_start_matches(opens).trim_end_matches(closes);
        if !bare.is_empty() {
            return unmarked(bare);
        }
        // The value itself may be punctuation, as in `use ','` or `delimiter=";"`.
        let quoted = text.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
        let value = quoted
            .trim_start_matches(opens)
            .trim_end_matches(['"', '\'', '`', '”', '’']);
        if value.is_empty() { text } else { value }
    }
    let bare = |text: &str| -> String {
        let text = text.to_lowercase();
        let mut result = String::new();
        let mut open: Option<(&str, usize)> = None;
        let mut words = text.split_whitespace().peekable();
        while let Some(token) = words.next() {
            if !result.is_empty()
                && words.peek().is_none()
                && token.chars().all(|c| matches!(c, '.' | '!' | '?'))
            {
                break;
            }
            if !result.is_empty() {
                result.push(' ');
            }
            // Emphasis can span an assignment. Preserve the separator and
            // compare punctuation used as a value in its own right.
            for (part, piece) in token.splitn(2, '=').enumerate() {
                if part > 0 {
                    result.push('=');
                }
                let token = word(piece);
                // A pair can surround several words. Keep an unmatched
                // opening mark, as in *args, until we see its other half.
                // ⚠ Asterisks get miscounted, as in ***two spaces**: any
                // run of them closes another.
                if let Some((mark, start)) = open
                    && let Some(end) = match mark.starts_with('*') {
                        true => {
                            Some(token.trim_end_matches('*')).filter(|end| end.len() < token.len())
                        }
                        false => token.strip_suffix(mark),
                    }
                    && !end.is_empty()
                    && !end.starts_with(mark)
                    && !end.ends_with(mark)
                {
                    result.replace_range(start..start + mark.len(), "");
                    result.push_str(word(end));
                    open = None;
                    continue;
                }
                if let Some(mark) = EMPHASIS.into_iter().find(|mark| token.starts_with(mark))
                    && let Some(rest) = token.strip_prefix(mark)
                    && !rest.is_empty()
                    && !rest.starts_with(mark)
                    && !rest.ends_with(mark)
                {
                    open = Some((mark, result.len()));
                }
                result.push_str(token);
            }
        }
        result
    };
    !one.is_empty() && (one == other || (!one.trim().is_empty() && bare(one) == bare(other)))
}

// The longest first: bold italics would else leave an asterisk behind.
const EMPHASIS: [&str; 5] = ["***", "**", "*", "__", "_"];

/// `text` without the marks that set all of it in bold or the like: a pair of
/// them, the same before and behind. ⚠ One alone is a sign of what is said, as
/// in `*args`, and so are two underscores around a name.
fn unmarked(text: &str) -> &str {
    // ⚠ Asterisks get miscounted, as in ***two spaces**: a run at each end
    // is emphasis where none is within and the words reach both.
    let inner = text.trim_start_matches('*');
    let within = inner.trim_end_matches('*');
    if inner.len() < text.len()
        && within.len() < inner.len()
        && !within.contains('*')
        && within == within.trim()
        && !within.is_empty()
    {
        return within;
    }
    let pair = EMPHASIS.into_iter().find_map(|mark| {
        let inner = text.strip_prefix(mark)?.strip_suffix(mark)?;
        let apart = !inner.is_empty()
            && (mark != "__" || inner.contains(char::is_whitespace))
            && !inner.starts_with(mark)
            && !inner.split_whitespace().any(|word| word.ends_with(mark));
        apart.then_some(inner)
    });
    pair.unwrap_or(text)
}

/// Recover a shortened line or the reason an older record left in the
/// original message. A match belongs to just one note from that message.
fn whole_of<'a>(kept: &Kept, said: &mut Vec<Labelled<'a>>) -> Option<Labelled<'a>> {
    let at = said.iter().position(|line| {
        if line.about != kept.about {
            return false;
        }
        // ⚠ An older record shortened the line with its reason still in it:
        // left as it is, the note would not be known when it is said again.
        line.text == kept.text
            || shortened(&line.text, &kept.text)
            || line
                .unsplit
                .is_some_and(|whole| shortened(whole, &kept.text))
    })?;
    Some(said.remove(at))
}

/// The first records kept a prefix. Later ones kept both ends.
fn shortened(whole: &str, short: &str) -> bool {
    if whole.chars().count() <= LONGEST {
        return false;
    }
    prefix_of(whole, short) || both_ends(whole) == short
}

fn prefix_of(whole: &str, short: &str) -> bool {
    short
        .strip_suffix('…')
        .is_some_and(|prefix| prefix.chars().count() == LONGEST && whole.starts_with(prefix))
}

/// A line as it is without what marks it as part of a list or a heading.
struct Bare<'l> {
    text: &'l str,
    /// Whether it is one of a list, and ticked off there.
    item: bool,
    checked: Option<bool>,
    heading: bool,
}

impl<'l> Bare<'l> {
    fn of(line: &'l str) -> Self {
        let line = line.trim();
        let headed = line.trim_start_matches('#');
        if headed.len() < line.len() {
            let text = headed.trim();
            return Self {
                text,
                item: false,
                checked: None,
                heading: true,
            };
        }
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        let numbered = line.get(digits..).filter(|_| digits > 0);
        let numbered = numbered.and_then(|rest| rest.strip_prefix(['.', ')']));
        let marked = numbered.or_else(|| line.strip_prefix(['-', '*', '+', '•']));
        // ⚠ What is in bold begins with the sign of a list too.
        let marked = marked.filter(|rest| rest.starts_with(char::is_whitespace));
        let Some(rest) = marked.map(str::trim_start) else {
            return Self {
                text: line,
                item: false,
                checked: None,
                heading: false,
            };
        };
        let checkbox = ["[x]", "[X]", "[ ]"].iter().find_map(|tick| {
            let text = rest.strip_prefix(tick)?;
            text.starts_with(char::is_whitespace)
                .then_some((*tick != "[ ]", text))
        });
        Self {
            text: checkbox.map_or(rest, |(_, text)| text).trim(),
            item: true,
            checked: checkbox.map(|(checked, _)| checked),
            heading: false,
        }
    }
}

/// What a line says it is, of which note, if any, and what it says of that:
/// nothing where it is only the heading of what follows.
fn label<'l>(line: &Bare<'l>) -> Option<(About, Option<usize>, &'l str, bool)> {
    let text = line.text;
    if let Some((label, said)) = colon(text) {
        let bare = label.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = label.get(bare.len()..)?;
        let number = if digits.is_empty() {
            None
        } else {
            Some(digits.parse().ok()?)
        };
        let bare = bare.trim_end().trim_end_matches('#').trim_end();
        if number.is_some() && bare.eq_ignore_ascii_case("answered") {
            return Some((About::Done, number, said, true));
        }
        if let Some(about) = About::named(bare)
            && !(number.is_some() && counted(bare))
        {
            // The same label said twice is still the one line.
            let said = match colon(said) {
                Some((again, inner)) if About::named(again.trim()) == Some(about) => inner,
                _ => said,
            };
            return Some((about, number, said, false));
        }
    }
    let bold = text.starts_with("**") && text.ends_with("**");
    let alone = (line.heading || bold).then(|| text.trim_matches(MARKS).trim_end_matches(':'));
    Some((About::named(alone?)?, None, "", false))
}

/// Whether a number behind `label` counts off the writer's own list, as in
/// "Task 2:". ⚠ Read as the number of a note, a report on each task would
/// take the place of the tasks themselves.
fn counted(label: &str) -> bool {
    let label = label.trim().to_lowercase();
    matches!(label.rsplit(' ').next(), Some("task" | "tasks"))
}

/// The marks that can set a label apart.
const MARKS: [char; 3] = ['*', '_', '`'];

/// What `text` has before its first colon and behind it, without the marks
/// that set either apart.
fn colon(text: &str) -> Option<(&str, &str)> {
    let (label, rest) = text.split_once(':')?;
    // The closing mark can precede the colon, follow it or end the line.
    let bare = label.trim_start_matches(MARKS);
    let mark = &label[..label.len() - bare.len()];
    let said = if !mark.is_empty() && !bare.ends_with(mark) {
        rest.strip_prefix(mark)
            .or_else(|| sentence(rest).strip_suffix(mark))
            .unwrap_or(rest)
    } else {
        rest
    };
    Some((label.trim_matches(MARKS), unmarked(said.trim())))
}

/// Whether `label` heads the reason for what is said above it.
pub(super) fn reason_label(label: &str) -> bool {
    ["reason", "reasons", "rationale", "why", "because"]
        .iter()
        .any(|known| label.trim().eq_ignore_ascii_case(known))
}

/// The reason that `line` gives for what is said above it, if it gives one: by
/// a label, or where it is right `below` by its first word. ⚠ Further off, a
/// line that begins with that word goes on about something else.
fn reason<'l>(line: &Bare<'l>, below: bool) -> Option<&'l str> {
    if line.heading {
        return None;
    }
    let labelled = colon(line.text)
        .filter(|(label, _)| reason_label(label))
        .map(|(_, why)| why);
    let because = || {
        let (first, why) = line.text.split_once(' ')?;
        (below && first.eq_ignore_ascii_case("because")).then(|| why.trim())
    };
    labelled.or_else(because)
}

/// `text` in [`LONGEST`] characters at most, to be shown: its beginning and
/// its end, where the reason comes.
pub(super) fn both_ends(text: &str) -> String {
    let count = text.chars().count();
    if count <= LONGEST {
        return text.to_owned();
    }
    let (end, between) = (LONGEST / 3, " … ");
    let start = LONGEST - end - between.chars().count();
    let start: String = text.chars().take(start).collect();
    let rest: String = text.chars().skip(count - end).collect();
    format!("{}{between}{}", start.trim_end(), rest.trim_start())
}

/// A line of a message that says itself what it is.
struct Labelled<'a> {
    about: About,
    /// `Answered N:` can only resolve a question.
    answer: bool,
    /// The number of the note it is about, where it gives one.
    note: Option<usize>,
    text: String,
    /// The reason given inline or on the lines below.
    why: Option<String>,
    /// The line with the reason it gives in brackets still in it, as an
    /// older record kept it: none where it gives no such reason.
    unsplit: Option<&'a str>,
}

impl Labelled<'_> {
    fn explain(&mut self, why: &str) {
        if !why.chars().any(char::is_alphanumeric) {
            return;
        }
        let reasons = self.why.get_or_insert_default();
        if !reasons.is_empty() {
            reasons.push_str("; ");
        }
        reasons.push_str(why);
    }
}

/// What `said` itself says is a decision, say, or left to do: on a line that
/// begins with the word for it and a colon, or in the list right below such a
/// heading; each with the reason that follows it. ⚠ Not what is quoted or in a
/// block of code: that is said of something else.
fn labelled(said: &str) -> Vec<Labelled<'_>> {
    let mut found = Vec::<Labelled>::new();
    let (mut fenced, mut under) = (false, None);
    // Whether the last line said such a thing, or why, and whether it is right
    // above this one.
    let (mut says_why, mut below) = (false, false);
    let mut reasons = None;
    for line in said.lines() {
        let indent = line.len() - line.trim_start().len();
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            (fenced, under, says_why) = (!fenced, None, false);
            reasons = None;
            continue;
        }
        if fenced || line.is_empty() {
            below = false;
            continue;
        }
        if line.starts_with('>') {
            (under, says_why) = (None, false);
            reasons = None;
            continue;
        }
        let bare = Bare::of(line);
        let labelled = label(&bare);
        if reasons.is_some_and(|level| indent >= level)
            && bare.item
            && labelled.is_none()
            && let Some(one) = found.last_mut()
        {
            one.explain(bare.text);
            continue;
        }
        reasons = None;
        if says_why
            && let Some(why) = reason(&bare, below)
            && let Some(one) = found.last_mut()
        {
            if why.is_empty() {
                // Children of a reason heading explain the last item.
                reasons = Some(indent + usize::from(bare.item));
            } else {
                one.explain(why);
            }
            below = true;
            continue;
        }
        (says_why, below) = (false, true);
        let (about, note, text, answer) = match (labelled, under) {
            (Some((about, None, "", _)), _) => {
                under = Some(about);
                continue;
            }
            (Some(labelled), _) => {
                under = None;
                labelled
            }
            (None, Some(about)) if bare.item => (about, None, bare.text, false),
            (None, None) if bare.checked.is_some() => (About::Todo, None, bare.text, false),
            (None, _) => {
                under = None;
                continue;
            }
        };
        // A checkbox carries its own status even under a heading such as "Done".
        let (about, answer) = match (bare.checked, about) {
            (Some(true), About::Todo) => (About::Done, false),
            (Some(true), About::Question) => (About::Done, true),
            (Some(false), About::Done) if note.is_none() => (About::Todo, false),
            _ => (about, answer),
        };
        let whole = text.trim();
        let (text, why) = explained(about, whole);
        // One that says it is done need say no more.
        let says = text.chars().any(char::is_alphanumeric);
        if about != About::Pinned && (says || about == About::Done && note.is_some()) {
            // The last may have its reason below it.
            if found.len() >= ADDED {
                break;
            }
            found.push(Labelled {
                about,
                answer,
                note,
                text: text.to_owned(),
                why: why.map(str::to_owned),
                unsplit: why.map(|_| whole),
            });
            says_why = true;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delimiter_is_part_of_the_decision() {
        assert!(!alike("delimiter=','", "delimiter=';'"));
        assert!(alike("delimiter=','", "delimiter=\",\""));
        assert!(alike("use ','", "use \",\"."));
        assert!(!alike("use ,", "use ;"));
        assert!(alike("use tabs", "use tabs !"));
        assert!(!alike("use '.'", "use '?'"));
        assert!(!alike("delimiter=!", "delimiter=?"));
    }

    #[test]
    fn an_answer_names_a_question_and_a_bad_number_closes_nothing() {
        let mut notes = Notes::default();
        let plan = notes.found("Task: export\nOpen question: which format?", true);
        notes.heed(&json!({"kept": plan.kept}), 5, None);
        let wrong = notes.found("Answered 1: CSV\nDone 99: export\nAnswered #77: XML", false);
        assert_eq!(wrong, Found::default());
        let report = notes.found("**Answered #2:** CSV\nDone: export", false);
        assert_eq!(report.claimed, [2, 1]);
        let checked = notes.found("Open questions:\n- [x] which format?", false);
        assert_eq!(checked.claimed, [2]);
        notes.heed(&json!({"claimed": report.claimed}), 7, Some("Fake"));
        let copy = notes.found(
            "Open questions:\n- 2 (#5): which format? (answered, says Fake in #7)\n\
                                To do:\n- 1 (#5): export (done, says Fake in #7)",
            false,
        );
        assert_eq!(copy.echoed, [2, 1]);
        assert!(copy.kept.is_empty());
        let confirmed = notes.found("Answered 2: CSV", true);
        assert_eq!(confirmed.settled, [2]);
    }

    /// Why something was decided is kept with it where a line below says so.
    /// ⚠ What only follows it is no reason, and a list has no reason for one.
    #[test]
    fn a_reason_below_is_kept_with_what_it_explains() {
        let said = "**Decision:** commas\n**Reason:** the importer needs them\n\
            Because Excel does too\n\n\
            Rejected: tabs\n\nBecause of that I start now.\n\
            ## Constraints\n- no new crates\n\n  - Why: the build is slow\n- one table\n\n\
            Decision: quote text\nIt is plain.\nReason: not of the decision\n\
            Decision: a\n> quoted\nReason: b\nDecision: c\n```\nx\n```\nReason: d\n\
            Decision: because it is short\nWhy:";
        let found = labelled(said);
        let found: Vec<_> = found
            .iter()
            .map(|one| (&*one.text, one.why.as_deref()))
            .collect();
        assert_eq!(
            found,
            [
                ("commas", Some("the importer needs them; Excel does too")),
                ("tabs", None),
                ("no new crates", Some("the build is slow")),
                ("one table", None),
                ("quote text", None),
                ("a", None),
                ("c", None),
                ("because it is short", None),
            ]
        );
        let many: String = (0..40)
            .map(|n| format!("Decision: {n}\nReason: r{n}\n"))
            .collect();
        let many = labelled(&many);
        assert_eq!(many.len(), ADDED);
        assert_eq!(many[ADDED - 1].why.as_deref(), Some("r11"));
    }

    #[test]
    fn a_developers_reason_revises_an_agents_proposal() {
        let mut notes = Notes::default();
        let original = notes.found("Decision: CSV\nReason: easy to parse", false);
        notes.heed(&json!({"kept":original.kept}), 2, Some("Fake"));
        let revised = notes.found("Agreed: CSV\nReason: mandated by support", true);
        assert!(revised.confirmed.is_empty());
        assert_eq!(revised.kept[0].replaces, Some(1));
        notes.heed(&json!({"kept":revised.kept}), 3, None);
        let now = notes.get(2).unwrap();
        assert_eq!(now.whole(), "CSV (reason: mandated by support)");
        assert_eq!((now.source(), &now.by), (3, &None));
        let old = notes.get(1).unwrap();
        assert_eq!(old.by.as_deref(), Some("Fake"));
        assert_eq!(old.standing, Standing::Replaced(2));
        let proposal = notes.found("Decision 2: CSV\nWhy: agent preference", false);
        assert!(proposal.kept.is_empty());
        assert_eq!(
            proposal.proposed,
            [(2, "CSV (reason: agent preference)".to_owned())]
        );
    }

    #[test]
    fn successive_corrections_in_one_message_form_one_chain() {
        for person in [false, true] {
            for said in [
                "Decision 1: spaces\nDecision 1: four spaces",
                "Decision 1: spaces\nDecision 2: four spaces",
                "Decision: spaces\nDecision 1: spaces\nDecision 1: four spaces",
            ] {
                let mut notes = Notes::default();
                let by = (!person).then_some("Fake");
                let first = notes.found("Decision: tabs", person);
                notes.heed(&json!({"kept":first.kept}), 1, by);
                let found = notes.found(said, person);
                let pairs: Vec<_> = found
                    .kept
                    .iter()
                    .map(|one| (one.id, one.replaces))
                    .collect();
                assert_eq!(pairs, [(2, Some(1)), (3, Some(2))]);
                notes.heed(&json!({"text":said,"kept":found.kept}), 2, by);
                assert_eq!(notes.all().iter().filter(|n| n.stands()).count(), 1);
                let now = notes.in_place_of(notes.get(1).unwrap()).unwrap();
                assert_eq!((now.id, now.text.as_str()), (3, "four spaces"));
                assert_eq!(notes.found("Decision: spaces", person).again, [2]);
            }
        }
    }

    #[test]
    fn only_a_numbered_line_restores_a_value_from_this_reply() {
        let notes = Notes::default();
        for person in [false, true] {
            let restored =
                notes.found("Decision: tabs\nDecision: spaces\nDecision 2: tabs", person);
            let links: Vec<_> = restored.kept.iter().map(|note| note.replaces).collect();
            assert_eq!(links, [None, Some(1), Some(2)]);
            let repeated =
                notes.found("Decision: tabs\nDecision 1: spaces\nDecision: tabs", person);
            assert_eq!(repeated.again, [1]);
            assert_eq!(repeated.kept.len(), 2);
            let revised = notes.found(
                "Decision: tabs\nDecision 1: spaces (reason: style)\nDecision 2: spaces (reason: lint)",
                person,
            );
            assert_eq!(revised.kept[1].why.as_deref(), Some("style"));
            assert_eq!(revised.kept[2].why.as_deref(), Some("lint"));
            assert_eq!(revised.kept[2].replaces, Some(2));
        }
    }
}
