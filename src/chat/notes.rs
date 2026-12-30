//! What the chat keeps as standing whoever works in it: what is wanted, what
//! was settled or ruled out, what is done and what is left, each with the
//! message it came from. All of it is read again from the record as a chat is
//! reopened.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::names::as_name;

/// The most a message can add at once, and the longest one it adds: with room
/// for the reason, which comes last.
const ADDED: usize = 12;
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
    /// It was done, or answered, by the message with this number, if any.
    Settled(Option<usize>),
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
        let what = match self.about {
            About::Question => "answered",
            _ => "done",
        };
        let claim = format!("{what}, says {} in #{number}", as_name(by));
        Some((*number, claim))
    }

    pub(super) fn stands(&self) -> bool {
        self.standing == Standing::Stands
    }

    /// Whether it is a message, whole, that is pinned.
    pub(super) fn is_message(&self) -> bool {
        self.about == About::Pinned && self.text.is_empty()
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
    Mark(usize, Deed),
    Unclear,
}

impl<'l> Asks<'l> {
    pub(super) fn read(line: &'l str) -> Self {
        let line = line.trim();
        if line.is_empty() {
            return Self::List;
        }
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        let (number, rest) = line.split_at_checked(digits).unwrap_or_default();
        if let Ok(number) = number.parse() {
            let rest = rest.trim_start().trim_start_matches([':', '=']).trim();
            return match rest.to_lowercase().as_str() {
                "" => Self::Unclear,
                "done" | "answered" => Self::Mark(number, Deed::Done),
                "drop" => Self::Mark(number, Deed::Drop),
                "keep" => Self::Mark(number, Deed::Keep),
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

/// `text` without the number of a message it ends in, as `(#4)` or `#4`; and
/// that number.
pub(super) fn sourced(text: &str) -> (&str, Option<usize>) {
    let bare = text.trim().trim_end_matches(')');
    let found = bare.rsplit_once('#').and_then(|(said, number)| {
        let said = said.strip_suffix('(').unwrap_or(said);
        let number = number.parse().ok()?;
        said.is_empty()
            .then_some("")
            .or_else(|| said.strip_suffix(char::is_whitespace))
            .map(|said| (said.trim_end(), Some(number)))
    });
    found.unwrap_or((text.trim(), None))
}

/// All that the chat keeps, by when it came to.
#[derive(Default)]
pub(super) struct Notes {
    all: Vec<Note>,
    /// The number of the last message by which any of them changed.
    pub(super) changed: usize,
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
        if let Some(new) = row.get("note").and_then(|new| Kept::deserialize(new).ok()) {
            self.add(new, number, None);
        }
        let kept = row.get("kept").and_then(Value::as_array);
        for new in kept.into_iter().flatten() {
            if let Ok(new) = Kept::deserialize(new) {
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
            self.mark(id, Deed::Done, number, Some(number));
        }
        for id in ids("confirmed") {
            self.mark(id, Deed::Keep, number, None);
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
            self.mark(id, deed, number, None);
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

    /// The note that stands and is `about` the same as `text`, and says it.
    pub(super) fn like(&self, about: About, text: &str) -> Option<&Note> {
        let mut standing = self.all.iter().rev().filter(|note| note.stands());
        standing.find(|note| note.about == about && alike(&note.text, text))
    }

    fn mark(&mut self, id: u64, deed: Deed, number: usize, by: Option<usize>) {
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
            let named = note.and_then(|id| self.get(id));
            if let Some(note) = named.filter(|note| note.stands()) {
                if about == About::Done {
                    if matches!(note.about, About::Todo | About::Question) {
                        found.over(note, person);
                    }
                    continue;
                }
                if alike(&note.text, &text) {
                    found.said_again(note, person);
                    continue;
                }
                if note.about == about && !person && note.by.is_none() {
                    found.proposed.push((note.id, text));
                    continue;
                }
            }
            let replaces = named.filter(|note| note.stands() && note.about == about);
            let same = |note: &&Note| alike(&note.text, &text);
            match self.all.iter().rev().find(same) {
                Some(note) if note.stands() => {
                    if about == About::Done && note.about == About::Todo {
                        found.over(note, person);
                    } else if about == note.about {
                        found.said_again(note, person);
                    }
                }
                Some(note) if !matches!(note.standing, Standing::Settled(_)) => {
                    found.again.push(note.id);
                }
                Some(_) => {}
                None => {
                    if found.kept.iter().any(|kept| alike(&kept.text, &text)) {
                        continue;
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
}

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
    /// What it, an agent's, would put in the place of what the person keeps:
    /// the number of that, and the text.
    pub(super) proposed: Vec<(usize, String)>,
}

impl Found {
    /// Takes in that the message says `note` is done: an agent's word, where it
    /// is not the `person`'s, for what those keep. That is told once.
    fn over(&mut self, note: &Note, person: bool) {
        let all = match (person || note.by.is_some(), &note.claimed) {
            (true, _) => &mut self.settled,
            (false, None) => &mut self.claimed,
            (false, Some(_)) => return,
        };
        if !all.contains(&note.id) {
            all.push(note.id);
        }
    }

    /// Takes in that the message says what `note` does: an agent's becomes the
    /// `person`'s where it is theirs.
    fn said_again(&mut self, note: &Note, person: bool) {
        if person && note.by.is_some() && !self.confirmed.contains(&note.id) {
            self.confirmed.push(note.id);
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

/// The line of the record that marks the note `id`.
pub(super) fn marked(id: usize, deed: Deed) -> Value {
    json!({ "id": id, "as": deed })
}

/// Whether two notes say the same, however they are written.
fn alike(one: &str, other: &str) -> bool {
    let bare = |text: &str| -> String {
        let words = text.to_lowercase();
        let words = words.split(|c: char| !c.is_alphanumeric());
        words
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let one = bare(one);
    !one.is_empty() && one == bare(other)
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
        return Some((about, note, rest.trim_start_matches(marks).trim()));
    }
    let bold = text.starts_with("**") && text.ends_with("**");
    let alone = (line.heading || bold).then(|| text.trim_matches(marks).trim_end_matches(':'));
    Some((About::named(alone?)?, None, ""))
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
        let mut kept: String = text.chars().take(LONGEST).collect();
        if text.chars().nth(LONGEST).is_some() {
            kept.push('…');
        }
        // One that says it is done need say no more.
        let says = text.chars().any(char::is_alphanumeric);
        if about != About::Pinned && (says || about == About::Done && note.is_some()) {
            found.push(Labelled {
                about,
                note,
                text: kept,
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
            ("4 done", Asks::Mark(4, Deed::Done)),
            ("4 drop", Asks::Mark(4, Deed::Drop)),
            ("4: keep", Asks::Mark(4, Deed::Keep)),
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
        assert_eq!(sourced("id, name #12"), ("id, name", Some(12)));
        assert_eq!(sourced("#4"), ("", Some(4)));
        for text in ["id, name", "issue#4", "colour #ff0", "a # b"] {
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
        let long = format!("Decision: {}", "a".repeat(LONGEST + 1));
        assert_eq!(labelled(&long)[0].text, format!("{}…", "a".repeat(LONGEST)));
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
        assert_eq!(notes.get(2).unwrap().standing, Standing::Settled(Some(6)));
        notes.heed(&json!({ "marked": marked(3, Deed::Drop) }), 7, None);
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
        notes.heed(&json!({ "marked": marked(2, Deed::Keep) }), 3, None);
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
