//! What the chat keeps as standing whoever works in it: what is wanted, what
//! was settled or ruled out, what is done and what is left, each with the
//! message it came from. All of it is read again from the record as a chat is
//! reopened.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::names::as_name;

/// The most a message can add at once.
const ADDED: usize = 12;

/// The most of a note that is shown where there is no room for all of it: with
/// room for the reason, which comes last. ⚠ Only shown: a note is all its line
/// says, and is known by that.
const LONGEST: usize = 500;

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
            Self::Objective => &["objective", "goal"],
            Self::Constraint => &["constraint", "constraints"],
            Self::Decision => &[
                "decision",
                "decisions",
                "decided",
                "agreed",
                "correction",
                "corrections",
            ],
            Self::Rejected => &["rejected", "ruled out", "rejected approaches"],
            Self::Pinned => &["pin", "pinned"],
            Self::Question => &["open question", "open questions", "question", "questions"],
            Self::Todo => &[
                "to do",
                "to-do",
                "todo",
                "todos",
                "next step",
                "next steps",
                "still to do",
                "remaining",
                "remaining work",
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

    /// The same of a `label` that may end in the number of a note there is.
    fn numbered(label: &str) -> Option<(Self, Option<usize>)> {
        let bare = label.trim_end_matches(|c: char| c.is_ascii_digit());
        let number = label
            .get(bare.len()..)
            .and_then(|digits| digits.parse().ok());
        let bare = bare.trim_end().trim_end_matches('#');
        Some((Self::named(bare)?, number))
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
    /// The number of the message, or the change, that it came from.
    pub(super) from: Option<usize>,
    /// The number of the message by which it is kept.
    pub(super) kept: usize,
    /// The agent whose word it is, by its name: none where it is the
    /// person's, or they made it theirs.
    pub(super) by: Option<String>,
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
    Over,
}

/// All that the chat keeps, by when it came to.
#[derive(Default)]
pub(super) struct Notes {
    all: Vec<Note>,
    /// The number of the last message by which any of them changed.
    pub(super) changed: usize,
    /// The messages that said again what a note says, by their numbers, each
    /// with the number of that note: whether it stood then or not.
    again: Vec<(usize, usize)>,
    /// An agent suggested changing a developer's note in this message.
    proposed: Vec<(usize, usize)>,
}

impl Notes {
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
        let (mut found, mut ids) = (Vec::new(), vec![note.id]);
        while let Some(id) = ids.pop() {
            let replaced = self.all.iter();
            for one in replaced.filter(|one| one.standing == Standing::Replaced(id)) {
                found.push(one);
                ids.push(one.id);
            }
        }
        found
    }

    /// Takes in a line of the chat's record, as it is written or read again:
    /// the message `number`, which the agent called `by` wrote, or the person.
    pub(super) fn heed(&mut self, row: &Value, number: usize, by: Option<&str>) {
        if row.get("undo").or_else(|| row.get("redo")).is_some() {
            // A completed task may have lost some of its changes, or got them back.
            self.changed = number;
        }
        if let Some(new) = row.get("note").and_then(|new| Kept::deserialize(new).ok()) {
            // Explicit pins and notes have no labelled message to carry this warning.
            if let Some(old) = self.aside_as_another(new.about, &new.text) {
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
                    && !alike(&note.text, &line.text)
                {
                    self.proposed.push((number, note.id));
                    self.changed = number;
                }
            }
        }
        for new in kept.into_iter().flatten() {
            if let Ok(mut new) = Kept::deserialize(new) {
                if let Some(whole) = said.as_mut().and_then(|said| whole_of(&new, said)) {
                    new.text = whole;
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
            // ⚠ Only a message there was before it: a record can be damaged.
            let by = marked.get("by").and_then(Value::as_u64);
            let by = by.and_then(|by| usize::try_from(by).ok());
            let by = by.filter(|by| (1..number).contains(by));
            self.mark(id, deed, number, by.unwrap_or(number));
        }
    }

    fn add(&mut self, new: Kept, number: usize, by: Option<&str>) {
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
                from: None,
                kept: number,
                by: None,
                standing: Standing::Dropped,
                claimed: None,
            });
        }
        let mut replaced = new.replaces;
        // There is one objective at a time, the person's before an agent's.
        if new.about == About::Objective && by.is_none() {
            let mut standing = self.all.iter().filter(|note| note.stands());
            let before = standing.find(|note| note.about == About::Objective);
            replaced = replaced.or(before.map(|note| note.id));
        }
        for note in &mut self.all {
            if Some(note.id) == replaced && note.stands() {
                note.standing = Standing::Replaced(new.id);
            }
        }
        self.all.push(Note {
            id: new.id,
            about: new.about,
            text: new.text,
            from: new.from.or(by.map(|_| number)),
            kept: number,
            by: by.map(str::to_owned),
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

    /// Whether a note `about` the same said `text` before, and what became
    /// of it: one that stands before any other, then the last.
    pub(super) fn said(&self, about: About, text: &str) -> Said<'_> {
        let same = |note: &&Note| note.about == about && alike(&note.text, text);
        let mut same = self.all.iter().rev().filter(same).peekable();
        let last = same.peek().copied();
        let Some(note) = same.find(|note| note.stands()).or(last) else {
            return Said::Never;
        };
        match note.standing {
            Standing::Stands => Said::Stands(note),
            Standing::Settled(_) => Said::Over,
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

    /// What the message `number` kept that was put aside since, each with what
    /// took its place, if anything did; then what it said again though that no
    /// longer stood, each with what stands in its place: those are `true`.
    /// ⚠ Not a pin that was only taken off: its message says what it did.
    pub(super) fn gone_of(&self, number: usize) -> impl Iterator<Item = Gone<'_>> {
        let kept = self.all.iter().filter(move |note| note.kept == number);
        let kept = kept.filter_map(|note| match note.standing {
            Standing::Replaced(by) => Some((note, self.get(by), false)),
            Standing::Dropped if !note.is_message() => Some((note, None, false)),
            _ => None,
        });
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

    /// The last note of another kind than `about` that said `text` and was
    /// put aside, where none of its kind says that now.
    pub(super) fn aside_as_another(&self, about: About, text: &str) -> Option<&Note> {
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
            Deed::Keep => note.by = None,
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
        let mut found = Found::default();
        for Labelled { about, note, text } in labelled(said) {
            // An agent does not say what the chat is for.
            if !person && about == About::Objective {
                continue;
            }
            // A list copied from the hand-over already has note and message numbers.
            if note.is_none()
                && let Some(old) = self.copied(about, &text)
            {
                if old.put_aside() {
                    found.says_again(old);
                } else if old.stands() {
                    found.said_again(old, person);
                }
                continue;
            }
            let named = note.and_then(|id| self.get(id));
            if let Some(old) = named
                && !old.stands()
                && (old.about == about || about == About::Done)
            {
                if old.put_aside() {
                    found.says_again(old);
                }
                continue;
            }
            let named = named.filter(|note| note.stands());
            if let Some(note) = named {
                if about == About::Done {
                    let ends = [About::Objective, About::Question, About::Todo];
                    if ends.contains(&note.about) {
                        found.over(note, person);
                    }
                    continue;
                }
                if note.about == about && alike(&note.text, &text) {
                    found.said_again(note, person);
                    continue;
                }
                if note.about == about && !person && note.by.is_none() {
                    if let Said::Aside(old, _) = self.said(about, &text) {
                        found.says_again(old);
                    }
                    found.proposed.push((note.id, text));
                    continue;
                }
            }
            // Done of a note that is over says nothing new.
            if text.is_empty() {
                continue;
            }
            // Done says of a to-do that it is, whatever else says the same.
            if about == About::Done
                && let Said::Stands(todo) = self.said(About::Todo, &text)
            {
                found.over(todo, person);
                continue;
            }
            let replaces = named.filter(|note| note.about == about);
            match self.said(about, &text) {
                Said::Stands(note) => found.said_again(note, person),
                // Put back by the one that took its place, it is said anew.
                Said::Aside(old, now)
                    if now.is_none() || now.map(|now| now.id) != replaces.map(|note| note.id) =>
                {
                    found.says_again(old);
                }
                // What an agent says is done stays so until the person says.
                Said::Over if !person => {}
                Said::Never | Said::Aside(..) | Said::Over => {
                    let same = |kept: &Kept| kept.about == about && alike(&kept.text, &text);
                    if found.kept.iter().any(same) {
                        continue;
                    }
                    // ⚠ Kept as what it is now, it is no less what was put
                    // aside as something else.
                    if let Some(old) = self.aside_as_another(about, &text) {
                        found.says_again(old);
                    }
                    found.kept.push(Kept {
                        id: self.next() + found.kept.len(),
                        about,
                        text,
                        from: None,
                        replaces: replaces.map(|note| note.id),
                    });
                }
            }
        }
        found
    }

    fn copied(&self, about: About, text: &str) -> Option<&Note> {
        let (label, body) = text.split_once("): ")?;
        let (id, source) = label.rsplit_once(" (#")?;
        let id = id.split_once(", said by ").map_or(id, |(id, _)| id);
        let note = self.get(id.parse().ok()?)?;
        let source = source.split(',').next()?.parse::<usize>().ok()?;
        (note.about == about && note.source() == source && alike(&note.text, body)).then_some(note)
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
    /// Takes in that the message says `note` is done: an agent's word, where it
    /// is not the `person`'s, for what those keep.
    fn over(&mut self, note: &Note, person: bool) {
        let all = if person || note.by.is_some() {
            &mut self.settled
        } else {
            &mut self.claimed
        };
        if !all.contains(&note.id) {
            all.push(note.id);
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
    pub(super) from: Option<usize>,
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

/// Whether two notes say the same, whatever their case, the space between
/// their words and the marks a sentence or a quote puts around one. ⚠ A sign
/// that is part of a word is part of what is said: C# is not C++.
fn alike(one: &str, other: &str) -> bool {
    fn word(text: &str) -> &str {
        let opens = ['(', '[', '"', '\'', '`', '“', '‘'];
        let closes = [
            '.', ',', ';', ':', '!', '?', ')', ']', '"', '\'', '`', '”', '’',
        ];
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
            if let Some((key, value)) = token.split_once('=') {
                result.push_str(word(key));
                result.push('=');
                result.push_str(word(value));
            } else {
                result.push_str(word(token));
            }
        }
        result
    };
    !one.is_empty() && (one == other || (!one.trim().is_empty() && bare(one) == bare(other)))
}

/// `text` without the marks that set all of it in bold or the like: a pair of
/// them, the same before and behind. ⚠ One alone is a sign of what is said, as
/// in `*args`, and so are two underscores around a name.
fn unmarked(text: &str) -> &str {
    let pair = ["**", "*", "_"].into_iter().find_map(|mark| {
        let inner = text.strip_prefix(mark)?.strip_suffix(mark)?;
        let apart = !inner.is_empty() && !inner.starts_with(mark) && !inner.ends_with(mark);
        apart.then_some(inner)
    });
    pair.unwrap_or(text)
}

/// The whole line that `kept`, of a record, holds shortened, among those its
/// message labels, which are `said`: one of the same kind that begins as it
/// does, or begins and ends so. It is taken from `said`, as the next that is
/// alike is another's.
fn whole_of(kept: &Kept, said: &mut Vec<Labelled>) -> Option<String> {
    let short = kept.text.chars().count();
    let begins = kept.text.strip_suffix('…').filter(|_| short == LONGEST + 1);
    let at = said.iter().position(|line| {
        let longer = line.text.chars().count() > LONGEST;
        let same = begins.is_some_and(|begins| line.text.starts_with(begins));
        longer && line.about == kept.about && (same || both_ends(&line.text) == kept.text)
    })?;
    Some(said.remove(at).text)
}

/// A line as it is without what marks it as part of a list or a heading.
struct Bare<'l> {
    text: &'l str,
    /// Whether it is one of a list, and ticked off there.
    item: bool,
    ticked: bool,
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
                ticked: false,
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
                ticked: false,
                heading: false,
            };
        };
        let ticked = ["[x]", "[X]"]
            .iter()
            .find_map(|tick| rest.strip_prefix(tick));
        let text = ticked.or_else(|| rest.strip_prefix("[ ]")).unwrap_or(rest);
        Self {
            text: text.trim(),
            item: true,
            ticked: ticked.is_some(),
            heading: false,
        }
    }
}

/// What a line says it is, of which note, if any, and what it says of that:
/// nothing where it is only the heading of what follows.
fn label<'l>(line: &Bare<'l>) -> Option<(About, Option<usize>, &'l str)> {
    let marks = ['*', '_', '`'];
    let text = line.text;
    if let Some((label, rest)) = text.split_once(':')
        && let Some((about, note)) = About::numbered(label.trim_matches(marks))
    {
        // Marks that open before the label and close it are its own; those
        // that do not close there end the line, and are no part of it either.
        let closed = rest.trim_start_matches(marks);
        let open = label.starts_with(['*', '_']) && closed.len() == rest.len();
        let said = if open {
            closed.trim_end_matches(['*', '_'])
        } else {
            closed
        };
        return Some((about, note, unmarked(said.trim())));
    }
    let bold = text.starts_with("**") && text.ends_with("**");
    let alone = (line.heading || bold).then(|| text.trim_matches(marks).trim_end_matches(':'));
    Some((About::named(alone?)?, None, ""))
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
struct Labelled {
    about: About,
    /// The number of the note it is about, where it gives one.
    note: Option<usize>,
    text: String,
}

/// What `said` itself says is a decision, say, or left to do: on a line that
/// begins with the word for it and a colon, or in the list right below such a
/// heading. ⚠ Not what is quoted or in a block of code: that is said of
/// something else.
fn labelled(said: &str) -> Vec<Labelled> {
    let mut found = Vec::new();
    let (mut fenced, mut under) = (false, None);
    for line in said.lines() {
        let line = line.trim();
        if line.starts_with("```") || line.starts_with("~~~") {
            (fenced, under) = (!fenced, None);
            continue;
        }
        if fenced || line.is_empty() {
            continue;
        }
        if line.starts_with('>') {
            under = None;
            continue;
        }
        let bare = Bare::of(line);
        let (about, note, text) = match (label(&bare), under) {
            (Some((about, None, "")), _) => {
                under = Some(about);
                continue;
            }
            (Some(labelled), _) => {
                under = None;
                labelled
            }
            (None, Some(about)) if bare.item => {
                let about = if bare.ticked { About::Done } else { about };
                (about, None, bare.text)
            }
            (None, _) => {
                under = None;
                continue;
            }
        };
        let text = text.trim();
        // One that says it is done need say no more.
        let says = text.chars().any(char::is_alphanumeric);
        if about != About::Pinned && (says || about == About::Done && note.is_some()) {
            found.push(Labelled {
                about,
                note,
                text: text.to_owned(),
            });
        }
        if found.len() >= ADDED {
            break;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A long line is shown by its beginning and its end: the reason comes
    /// last.
    #[test]
    fn a_long_line_is_shown_with_its_reason() {
        let said = format!("{}because the linter wants it", "word ".repeat(140));
        let shown = both_ends(&said);
        assert!(shown.chars().count() <= LONGEST, "{shown}");
        assert!(
            shown.starts_with("word word") && shown.contains(" … "),
            "{shown}"
        );
        assert!(shown.ends_with("because the linter wants it"), "{shown}");
        let short = "use tabs, because the linter wants it";
        assert_eq!(both_ends(short), short);
    }

    /// ⚠ A line is kept whole, however long: two that differ only halfway are
    /// two, and one that was corrected is known by all it says.
    #[test]
    fn a_long_line_is_kept_whole() {
        let line = |middle: &str| {
            format!(
                "Decision: {}{middle} {}because the linter wants it",
                "word ".repeat(70),
                "more ".repeat(70)
            )
        };
        let first = line("FIRST");
        assert_eq!(
            labelled(&first)[0].text,
            first.strip_prefix("Decision: ").unwrap()
        );
        let mut notes = Notes::default();
        let both = format!("{first}\n{}", line("LATER"));
        let found = notes.found(&both, false);
        assert_eq!(found.kept.len(), 2, "{found:?}");
        notes.heed(&json!({ "kept": found.kept }), 2, Some("Fake"));
        let corrected = json!({ "note": { "id": 3, "about": "decision", "text": "short",
            "replaces": 1 } });
        notes.heed(&corrected, 3, None);
        let again = notes.found(&both, false);
        assert_eq!((again.kept, again.again), (vec![], vec![1]));
    }

    /// ⚠ A record of before holds a long line by how it begins, or by both its
    /// ends: read again, the note is the whole line of its message, and saying
    /// that once more does not make it stand.
    #[test]
    fn a_shortened_line_of_an_older_record_is_read_whole() {
        let whole = format!("{}LATER {}the reason", "a ".repeat(300), "b ".repeat(300));
        let said = format!("Here it is.\nDecision: {whole}\nTo do: test it");
        let begins: String = whole.chars().take(LONGEST).collect();
        for short in [format!("{begins}…"), both_ends(&whole)] {
            let mut notes = Notes::default();
            let row = json!({ "by": "fake", "text": said, "kept": [
                { "id": 1, "about": "decision", "text": short },
                { "id": 2, "about": "todo", "text": "test it" } ] });
            notes.heed(&row, 2, Some("Fake"));
            assert_eq!(notes.get(1).unwrap().text, whole);
            let corrected = json!({ "note": { "id": 3, "about": "decision", "text": "short",
                "replaces": 1 } });
            notes.heed(&corrected, 3, None);
            let again = notes.found(&said, false);
            assert_eq!((again.kept, again.again), (vec![], vec![1]), "{short}");
        }
    }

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

    /// ⚠ What was said before is found by what it is and by all it says, its
    /// signs too: a to-do does not pass for a decision, nor C# for C++.
    #[test]
    fn a_note_is_matched_by_what_it_is_and_all_it_says() {
        let mut notes = Notes::default();
        let note = |id: usize, about: &str, text: &str, replaces: Option<usize>| json!({ "note": { "id": id, "about": about, "text": text, "replaces": replaces } });
        notes.heed(&note(1, "decision", "use C++", None), 1, None);
        notes.heed(&note(2, "decision", "use Rust", Some(1)), 2, None);
        for person in [true, false] {
            let found = notes.found("Decision: use C#", person);
            assert_eq!((found.kept.len(), &found.again), (1, &vec![]), "{person}");
            let found = notes.found("Decision: `Use  C++`.", person);
            assert_eq!((found.kept.len(), &found.again), (0, &vec![1]), "{person}");
        }
        // A to-do that says the same is neither the decision nor its place.
        notes.heed(&note(3, "todo", "use C++", None), 3, None);
        let found = notes.found("Decision: use C++", false);
        assert_eq!((found.kept.len(), found.again), (0, vec![1]));
        notes.heed(&note(4, "todo", "zulu", None), 4, None);
        let found = notes.found("Decision: zulu", false);
        assert_eq!(found.kept.len(), 1, "{found:?}");
        // Done says of a to-do that it is, and of an objective by its number.
        notes.heed(&note(5, "objective", "ship it", None), 5, None);
        let found = notes.found("Done: zulu\nDone 5:", false);
        assert_eq!((found.kept.len(), found.claimed), (0, vec![4, 5]));
    }

    /// ⚠ The marks that set a line or a word in bold hide nothing that was
    /// said before; the signs of a name are part of it. What an agent would
    /// put in the place of the person's is marked too where it was said before.
    #[test]
    fn marks_of_emphasis_hide_nothing_that_was_said_before() {
        let mut notes = Notes::default();
        let note = |id: usize, text: &str, replaces: Option<usize>| json!({ "note": { "id": id, "about": "decision", "text": text, "replaces": replaces } });
        notes.heed(&note(1, "use spaces", None), 1, None);
        notes.heed(&note(2, "use tabs", Some(1)), 2, None);
        for said in [
            "**Decision: use spaces**",
            "Decision: *use spaces*",
            "Decision: use _spaces_",
            "__Decision:__ **use spaces**",
        ] {
            let found = notes.found(said, false);
            assert_eq!((found.kept.len(), found.again), (0, vec![1]), "{said}");
        }
        let found = notes.found("Decision: use *args and __init__", false);
        assert_eq!(found.kept[0].text, "use *args and __init__");
        let found = notes.found("Decision 2: use spaces", false);
        assert_eq!((found.proposed.len(), found.again), (1, vec![1]));
        // Said while it stood, a message is known to have said it.
        let found = notes.found("Decision: use tabs", false);
        assert_eq!((found.kept.len(), found.echoed), (0, vec![2]));
    }

    /// What a line after `/note` asks for is told by its first word, with a
    /// colon behind it or not, and by a number for a note there is.
    #[test]
    fn a_note_is_asked_for_by_what_it_is_or_by_its_number() {
        use About::{Decision, Question, Rejected, Todo};
        for (line, asks) in [
            ("", Asks::List),
            (
                "decision: id, name: total",
                Asks::New(Decision, "id, name: total"),
            ),
            ("Decision id first", Asks::New(Decision, "id first")),
            (
                "open question which locale?",
                Asks::New(Question, "which locale?"),
            ),
            ("to do write the tests", Asks::New(Todo, "write the tests")),
            (
                "rejected: a stream, because: slow",
                Asks::New(Rejected, "a stream, because: slow"),
            ),
            ("3: id, name, amount", Asks::Correct(3, "id, name, amount")),
            ("3 id", Asks::Correct(3, "id")),
            ("4 done", Asks::Mark(4, Deed::Done, None)),
            ("4 answered (#7)", Asks::Mark(4, Deed::Done, Some(7))),
            ("4 done #7", Asks::Unclear),
            ("4 answered #7", Asks::Unclear),
            ("4: done #7", Asks::Correct(4, "done #7")),
            ("4 drop", Asks::Mark(4, Deed::Drop, None)),
            ("4: keep", Asks::Mark(4, Deed::Keep, None)),
            ("4 drop (#7)", Asks::Unclear),
            ("4 keep (#7)", Asks::Unclear),
            ("4", Asks::Unclear),
            ("decision:", Asks::Unclear),
            ("the columns are id and name", Asks::Unclear),
        ] {
            assert_eq!(Asks::read(line), asks, "{line:?}");
        }
    }

    /// The message a note is from is named at its end.
    #[test]
    fn a_note_can_say_which_message_it_is_from() {
        assert_eq!(sourced("id, name (#4)"), ("id, name", Some(4)));
        assert_eq!(sourced("(#4)"), ("", Some(4)));
        // ⚠ An issue, a colour or a heading is no message of the chat.
        for text in [
            "id, name",
            "id, name #12",
            "because of issue #1",
            "issue#4",
            "colour #ff0",
            "a # b",
            "#4",
            "see (#4) there",
            "f(#4)",
        ] {
            assert_eq!(sourced(text), (text, None));
        }
    }

    /// An agent's own label says what something is, however it writes that: on
    /// one line, or above a list.
    #[test]
    fn what_a_message_labels_itself_is_found() {
        use About::{Constraint, Decision, Done, Question, Rejected, Todo};
        let said = "Here is the plan.\n\
            **Decision:** the columns go id, name, total.\n\
            - Rejected: a stream, because 100 rows need none\n\
            \n## Open questions\n\n1. Which locale?\n2) Which quotes?\n\nAnd so on.\n\
            - not one of them\n\
            **To do**\n- [x] read the code\n- [ ] write the tests\n\
            > Decision: quoted\n```\nDecision: in code\n```\n\
            Constraints:\n* none is a colon: here\n\
            The decision: is not at the start\nDecision:\n";
        let found = labelled(said);
        let found: Vec<_> = found.iter().map(|one| (one.about, &*one.text)).collect();
        assert_eq!(
            found,
            [
                (Decision, "the columns go id, name, total."),
                (Rejected, "a stream, because 100 rows need none"),
                (Question, "Which locale?"),
                (Question, "Which quotes?"),
                (Done, "read the code"),
                (Todo, "write the tests"),
                (Constraint, "none is a colon: here"),
            ]
        );
        let many: String = (0..40).map(|n| format!("Decision: {n}\n")).collect();
        assert_eq!(labelled(&many).len(), ADDED);
        // ⚠ A long one is kept whole: shortened, it would pass for another.
        let long = format!("Decision: {}", "a".repeat(LONGEST + 1));
        assert_eq!(labelled(&long)[0].text, "a".repeat(LONGEST + 1));
        // Why comes last in a line, and is kept with what it is the reason of.
        let why = "since the import would break on them";
        let rejects = format!("Rejected: {}{why}", "tabs between the columns, ".repeat(16));
        assert!(labelled(&rejects)[0].text.ends_with(why));
    }

    /// The rows of a record give the same notes as when they were written: one
    /// that takes another's place, one that is done, one taken off. ⚠ What no
    /// longer stands does not come to stand because it is said again.
    #[test]
    fn a_note_that_was_replaced_never_stands_again() {
        let mut notes = Notes::default();
        let decided = "Decision: id, name, total\nTo do: write the tests";
        let found = notes.found(decided, false);
        notes.heed(&json!({ "kept": found.kept }), 2, Some("Fake"));
        let first = notes.get(1).unwrap();
        assert_eq!((first.from, first.by.as_deref()), (Some(2), Some("Fake")));
        let corrected = json!({ "note": { "id": 3, "about": "decision",
            "text": "id, name, amount", "from": 3, "replaces": 1 } });
        notes.heed(&corrected, 4, None);
        assert_eq!(notes.get(1).unwrap().standing, Standing::Replaced(3));
        let stale = notes.found("Decision 1: id, title", false);
        assert_eq!((stale.kept, stale.again), (vec![], vec![1]));
        let copied = notes.found("To do:\n- 2, said by Fake (#2): write the tests", false);
        assert_eq!((copied.kept, copied.echoed), (vec![], vec![2]));
        let copied = notes.found("Decisions:\n- 3 (#3): id, name, amount", false);
        assert_eq!((copied.kept, copied.echoed), (vec![], vec![3]));
        let different = notes.found("To do:\n- 2 (#7): write the tests", false);
        assert_eq!(different.kept.len(), 1);
        let before: Vec<usize> = notes
            .before(&notes.all()[2])
            .iter()
            .map(|one| one.id)
            .collect();
        assert_eq!(before, [1]);

        // Said once more, in other marks: neither new, nor what it was.
        let again = notes.found(
            "**Decision**: ID, name, total.\nDone: write the tests",
            false,
        );
        assert_eq!(
            (again.kept, again.settled, again.again),
            (vec![], vec![2], vec![1])
        );
        notes.heed(&json!({ "settled": [2] }), 6, Some("Fake"));
        assert_eq!(notes.get(2).unwrap().standing, Standing::Settled(6));
        notes.heed(&json!({ "marked": marked(3, Deed::Drop, None) }), 7, None);
        assert_eq!(notes.get(3).unwrap().standing, Standing::Dropped);
        assert!(!notes.all().iter().any(Note::stands));
        assert_eq!(notes.changed, 7);
        // One whose line is lost leaves its number, and stands no more; one that
        // follows none of the others adds nothing.
        let row = |id: usize| json!({ "note": { "id": id, "about": "decision", "text": "x" } });
        notes.heed(&row(5), 8, None);
        assert_eq!(notes.next(), 6);
        assert!(!notes.get(4).unwrap().stands() && notes.get(5).unwrap().stands());
        for id in [5, 99] {
            notes.heed(&row(id), 9, None);
            assert_eq!((notes.next(), notes.changed), (6, 8));
        }
    }

    /// A label can give the number of a note. ⚠ An agent puts nothing in the
    /// place of what the person keeps, or made theirs: that is only proposed.
    #[test]
    fn an_agent_corrects_only_what_an_agent_said() {
        let mut notes = Notes::default();
        notes.heed(
            &json!({ "note": { "id": 1, "about": "decision", "text": "id, name, total" } }),
            1,
            None,
        );
        let said = "Decision: quote every field\nTo do: write the tests";
        let found = notes.found(said, false);
        notes.heed(&json!({ "kept": found.kept }), 2, Some("Fake"));

        let said = "Decision 1: id, name\n**Decision #2:** quote only text\nDone 3:\n\
            Decision 1: id, name, total\nDecision 9: a new one";
        let found = notes.found(said, false);
        assert_eq!(found.proposed, [(1, "id, name".to_owned())]);
        assert_eq!(found.settled, [3]);
        let kept: Vec<_> = found
            .kept
            .iter()
            .map(|one| (one.id, one.replaces))
            .collect();
        assert_eq!(kept, [(4, Some(2)), (5, None)]);
        assert_eq!(
            notes.found("Decision 1: id, name", true).kept[0].replaces,
            Some(1)
        );
        notes.heed(&json!({ "marked": marked(2, Deed::Keep, None) }), 3, None);
        let found = notes.found("Decision 2: quote only text", false);
        assert_eq!(found.proposed, [(2, "quote only text".to_owned())]);
    }

    /// There is one objective at a time, and an agent says none.
    #[test]
    fn a_new_objective_takes_the_place_of_the_one_before() {
        let mut notes = Notes::default();
        assert_eq!(notes.found("Goal: rewrite it all", false), Found::default());
        for (id, text) in [(1, "an export"), (2, "a CSV export")] {
            let row = json!({ "note": { "id": id, "about": "objective", "text": text } });
            notes.heed(&row, id, None);
        }
        let standing = notes.all().iter().filter(|note| note.stands());
        assert_eq!(standing.map(|note| note.id).collect::<Vec<_>>(), [2]);
    }
}
