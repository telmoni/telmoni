//! The chat as it happened, kept in a file as it goes: a line of JSON for
//! each thing said or done.

use std::collections::{BTreeSet, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use super::files::{Files, read_path, read_paths};
use super::handoff::Change;
use super::notes::{Found, Note, Notes};
use super::output::Output;
use super::review::heeds;
use super::seats::how_begun;
use super::sessions::{Began, Sessions};
use super::thread::Hidden;
use super::{Chat, changes};
use crate::acp::text;
use crate::snapshots::How;
use crate::text::cut_to;
use crate::text::printable;
use crate::tui::{Handoff, Reply};

/// What is said of a record whose last line has no end.
const CUT_SHORT: &str = "(⚠ the last line of this chat's record was cut short as the chat ended: \
                         what it was to keep is lost)";

/// The most turns of a reopened chat drawn again.
const REDRAWN: usize = 6;

/// How a record is written, which its first row says. ⚠ Another number is for
/// rows that this program would misread: what is only added to one keeps it.
pub const WRITTEN_AS: u64 = 1;

/// One thing that happened in the chat, as a hand-over tells it.
pub(super) enum Entry {
    Developer {
        /// The agent it went to.
        to: String,
        text: String,
    },
    Agent {
        /// The agent and model that wrote it.
        by: String,
        /// What it said, and how its turn ended when that was not by itself.
        text: String,
        /// It said nothing: its text is only how its turn ended.
        silent: bool,
        /// The files it changed, as it said.
        files: Vec<String>,
        /// How other files changed while it worked, which it did not say.
        unsaid: Vec<(How, PathBuf)>,
    },
    /// Something that happened to the files outside an agent's turn, as
    /// each agent is told it.
    Told(Told),
}

impl Entry {
    /// Who said it, as a list of messages has it.
    pub(super) fn who(&self) -> String {
        match self {
            Self::Developer { to, .. } => format!("you to {to}"),
            Self::Agent { by, .. } => by.clone(),
            Self::Told(_) => "told".to_owned(),
        }
    }

    pub(super) fn text(&self) -> &str {
        match self {
            Self::Developer { text, .. } | Self::Agent { text, .. } => text,
            Self::Told(told) => &told.line,
        }
    }
}

/// Something said in a chat, as one who looks through its record finds it.
pub struct Said {
    /// Its number there, from one, as `/thread` has it.
    pub number: usize,
    pub who: String,
    pub text: String,
}

/// All that was said in the chat whose record has these `rows`, in order.
#[must_use]
pub fn said(rows: &[Value]) -> Vec<Said> {
    let entries = entries(rows).into_iter().zip(1..);
    let said = entries.map(|(entry, number)| Said {
        number,
        who: entry.who(),
        text: entry.text().to_owned(),
    });
    said.collect()
}

/// A line told of the files here.
pub(super) struct Told {
    pub(super) line: String,
    /// The files it names, and the line without their names: one may be
    /// private by the time an agent is told.
    pub(super) names: BTreeSet<PathBuf>,
    pub(super) unnamed: String,
    /// The number of the message it names a turn by, where it does.
    pub(super) asked: Option<usize>,
    /// It is what an agent said once its turn was over.
    pub(super) late: bool,
    /// It is a word of the developer's, or of this program's, and of no turn.
    pub(super) note: bool,
}

/// Where an entry came from, as the chat shows it again.
struct Origin {
    /// The id of the agent that it was said to or by, where it was.
    agent: Option<String>,
    /// Who signed it, where an agent said it after its turn.
    late: Option<String>,
    /// What of its end is this program's own word.
    own: String,
}

impl Origin {
    fn words<'a>(&self, text: &'a str) -> &'a str {
        text.strip_suffix(&self.own).unwrap_or(text)
    }

    fn reply(&self, number: usize, entry: &Entry) -> Option<Reply> {
        let id = self.agent.as_deref()?;
        let (signed, body, status) = match entry {
            Entry::Agent {
                by,
                text,
                silent: false,
                ..
            } => {
                // A stop reason may contain an arbitrary error from the agent.
                let status = if self.own.is_empty() { "" } else { "partial" };
                (by.as_str(), self.words(text), status)
            }
            Entry::Told(told) => (
                self.late.as_deref()?,
                told.line.split_once('\n')?.1,
                "after turn",
            ),
            _ => return None,
        };
        Reply::new(number, id, signed, body, status)
    }
}

/// The chat as it happened, for catching agents up and reopening it. ⚠ It
/// holds what the person typed: private to them, and never sent anywhere.
#[derive(Default)]
pub(super) struct Record {
    /// What a record reopened says of the files, until the chat takes it.
    pub(super) files: Files,
    /// What was said and done. ⚠ Each has its number here, from one: that is
    /// what a person, a note and an agent's copy of the chat name it by.
    pub(super) entries: Vec<Entry>,
    /// Where each came from, in the order of those.
    from: Vec<Origin>,
    /// What each agent that joined last called itself, by its id.
    pub(super) names: HashMap<String, String>,
    /// Each name one ever had here, behind its id.
    pub(super) called: BTreeSet<(String, String)>,
    /// The number of the colour each was told apart by.
    pub(super) colours: HashMap<String, usize>,
    /// What stands whoever works here, and what is kept from whom.
    pub(super) notes: Notes,
    pub(super) hidden: Hidden,
    /// What each agent was let have of the chat, by its id.
    had: HashMap<String, Had>,
    /// The sessions its agents can open again.
    pub(super) sessions: Sessions,
    /// The agents that review, by their ids: none of them can change a file.
    pub(super) reviewers: BTreeSet<String>,
    /// Whether the chat was held before: what its agents used then is not kept.
    pub(super) reopened: bool,
    /// What is wrong with the record, until the person is told, a line each.
    pub(super) wrong: Vec<String>,
    pub(super) change: Option<Change>,
    /// Only attempts in the redrawn tail. Never a source for a retry.
    submitted: HashMap<usize, Option<Handoff>>,
    recording: bool,
    file: Option<std::fs::File>,
    pub(super) path: Option<PathBuf>,
    /// Why the record stopped being written, until the person is told.
    pub(super) unwritten: Option<String>,
}

/// What an agent was let have, whatever session it was told that in: the first
/// `through` messages, none before it was sent any that did not go alone, but
/// for those it was told `without`; and its `own`.
#[derive(Default)]
struct Had {
    through: Option<usize>,
    /// What was excluded from it as all else went. ⚠ Nobody has said yes to
    /// sending that, also where it is included by now.
    without: BTreeSet<usize>,
    own: BTreeSet<usize>,
}

impl Had {
    fn has(&self, number: usize) -> bool {
        let told = self.through.is_some_and(|through| number <= through);
        self.own.contains(&number) || told && !self.without.contains(&number)
    }
}

/// How much of the chat goes with the message `index`, an agent being told of
/// the first `through` before it. Mark even a full hand-over for a line that
/// might otherwise be mistaken for an older command sent alone.
pub(super) fn with_through(row: Value, index: usize, through: Option<usize>) -> Value {
    match through {
        // By how many it lacks: a line that is lost changes the numbers.
        Some(through) => {
            let lacks = index.checked_sub(through).filter(|&n| n > 0 || slash(&row));
            with(row, "lacks", lacks)
        }
        None => with(row, "alone", Some(true)),
    }
}

fn slash(row: &Value) -> bool {
    text(row, "text").is_some_and(|s| s.trim_start().starts_with('/'))
}

/// What went with the developer's message at `index`. A count that cannot be
/// read grants nothing. Older commands could go alone without saying so.
fn read_through(row: &Value, index: usize, handoff: Option<&Value>) -> Option<usize> {
    if row.get("alone").is_some() {
        return None;
    }
    if let Some(lacks) = row.get("lacks") {
        return index.checked_sub(usize::try_from(lacks.as_u64()?).ok()?);
    }
    if slash(row) {
        // A path can start with / too. Use the original hand-over for this
        // attempt, even if the developer later edited its text down to nothing.
        let sent = handoff?;
        let edited = sent.get("edited").and_then(Value::as_bool) == Some(true);
        if sent.get("id")?.as_u64()? != row.get("attempt")?.as_u64()?
            || text(sent, "recipient")? != text(row, "to")?
            || (text(sent, "context").is_none() && !edited)
        {
            return None;
        }
    }
    Some(index)
}

impl Record {
    /// A record written to `path`, its first line saying where the chat is
    /// held; why it is kept in memory alone, when it cannot be written.
    pub(super) fn open(path: Option<&Path>, cwd: &Path) -> (Self, Option<String>) {
        let mut record = Self {
            recording: path.is_some(),
            ..Self::default()
        };
        let Some(path) = path else {
            return (record, None);
        };
        // A record already there is a chat reopened, and goes on in place.
        let earlier = std::fs::read(path).ok();
        record.reopened = earlier.is_some();
        let opened = match &earlier {
            Some(_) => std::fs::OpenOptions::new().append(true).open(path),
            None => create_private(path),
        };
        match opened {
            Ok(mut file) => {
                let mut damaged = Vec::new();
                if let Some(earlier) = &earlier {
                    let earlier = record.reopen(earlier);
                    damaged = newly_damaged(&earlier);
                    record.change = Change::last(&earlier.rows);
                    record.files = Files::replay(&earlier.rows);
                    // End a torn row before appending, without turning it into a committed event.
                    if earlier.cut_short
                        && let Err(why) = file.write_all(b"!\n")
                    {
                        return (record, Some(why.to_string()));
                    }
                    if earlier.cut_short {
                        record.wrong.push(CUT_SHORT.to_owned());
                    }
                }
                record.file = Some(file);
                record.path = Some(path.to_owned());
                let opening = match earlier {
                    Some(_) => json!({ "reopened": now() }),
                    None => json!({ "chat": WRITTEN_AS, "cwd": cwd, "started": now() }),
                };
                record.write(&opening);
                if !damaged.is_empty() {
                    record.doubt(&damaged);
                }
                (record, None)
            }
            Err(why) => {
                // A read-only record still says which agents must review.
                if let Some(earlier) = earlier {
                    record.reopen(&earlier);
                }
                (record, Some(format!("{why}")))
            }
        }
    }

    /// Keeps all that was said so far from every agent, the `lines` of the
    /// record being damaged. ⚠ One of them may have said that a message is kept
    /// from an agent, or that a decision no longer stands. It is written down,
    /// so that what the person lets through again stays so.
    fn doubt(&mut self, lines: &[usize]) {
        let count = self.entries.len();
        let all: Vec<usize> = (1..=count).collect();
        self.keep(&json!({ "damaged": lines, "hide": all, "for": null }));
        let which = match lines {
            [one] => format!("line {one} of this chat's record is damaged"),
            [first, ..] => format!(
                "{} of this chat's record are damaged, line {first} the first",
                changes::some(lines.len(), "line")
            ),
            [] => return,
        };
        self.wrong.push(match count {
            0 => format!("(⚠ {which})"),
            _ => format!(
                "(⚠ {which}: it may have said that a message is kept from an agent. All that was \
                 said before is kept from every agent now: /include 1-{count} lets them have it \
                 again, and /note lists what is kept)"
            ),
        });
    }

    /// Has all that was written outlast the computer, where it is recorded.
    pub(super) fn synced(&self) -> Result<()> {
        if self.recording {
            let file = self.file.as_ref();
            file.context("this chat can no longer be recorded")?
                .sync_all()?;
        }
        Ok(())
    }

    /// The number of the message that began the `turn`th turn of the chat.
    pub(super) fn asked_in(&self, turn: u64) -> Option<usize> {
        let turn = usize::try_from(turn).ok()?;
        let mut asked = self.entries.iter().zip(1..);
        asked
            .by_ref()
            .filter(|(entry, _)| matches!(entry, Entry::Developer { .. }))
            .nth(turn.checked_sub(1)?)
            .map(|(_, number)| number)
    }

    /// Adds `entry`, written as `line`.
    pub(super) fn push(&mut self, entry: Entry, line: Value) {
        self.add(entry, &line, None);
        self.write(&line);
    }

    /// Adds `entry` to what is known here, with what its `line` keeps.
    fn add(&mut self, entry: Entry, line: &Value, handoff: Option<&Value>) {
        let number = self.entries.len() + 1;
        let by = match &entry {
            Entry::Agent { by, .. } => Some(by.as_str()),
            Entry::Told(told) if told.late => {
                if let Some(id) = text(line, "late") {
                    self.sessions.spoke_late(id, number - 1);
                }
                text(line, "signed")
            }
            _ => None,
        };
        self.let_have(&entry, line, handoff);
        let agent = match entry {
            Entry::Developer { .. } => text(line, "to"),
            Entry::Agent { .. } => text(line, "by"),
            Entry::Told(_) => text(line, "late"),
        };
        let late = matches!(&entry, Entry::Told(told) if told.late);
        self.from.push(Origin {
            agent: agent.map(str::to_owned),
            late: text(line, "signed").filter(|_| late).map(str::to_owned),
            own: match entry {
                Entry::Agent { .. } => told("", stopped(line)),
                _ => String::new(),
            },
        });
        let start = self.notes.all().len();
        self.notes.heed(line, number, by);
        self.notes.link_pins(start, |source| {
            self.entries.get(source.checked_sub(1)?).map(Entry::text)
        });
        match heeds(line) {
            Some((id, true)) => {
                self.reviewers.insert(id.to_owned());
            }
            Some((id, false)) => {
                self.reviewers.remove(id);
            }
            None => {}
        }
        self.entries.push(entry);
    }

    /// Keeps whom this message is of and what its agent was let have with it.
    fn let_have(&mut self, entry: &Entry, line: &Value, handoff: Option<&Value>) {
        let key = match entry {
            Entry::Developer { .. } => "to",
            Entry::Agent { .. } => "by",
            Entry::Told(_) => "late",
        };
        let Some(id) = text(line, key) else {
            return;
        };
        let mut had = self.had.remove(id).unwrap_or_default();
        had.own.insert(self.entries.len() + 1);
        if matches!(entry, Entry::Developer { .. })
            && let Some(through) = read_through(line, self.entries.len(), handoff)
        {
            let through = through.max(had.through.unwrap_or(0));
            let without = (1..=through).filter(|one| !had.has(*one) && self.hides(*one, id));
            had.without = without.collect();
            had.through = Some(through);
        }
        self.had.insert(id.to_owned(), had);
    }

    /// The messages that wait for a yes before the agent `id` is told them, by
    /// their numbers: what others were asked and said since it was last caught
    /// up. ⚠ One that was sent nothing yet was let have nothing. What the chat
    /// itself tells goes to an agent that works here unasked.
    pub(super) fn waiting_for(&self, id: &str) -> BTreeSet<usize> {
        let Some(had) = self.had.get(id).filter(|had| had.through.is_some()) else {
            let own = self.had.get(id).map(|had| &had.own);
            let all = 1..=self.entries.len();
            return all
                .filter(|number| own.is_none_or(|own| !own.contains(number)))
                .collect();
        };
        let others = self.entries.iter().zip(1..).filter(|(entry, number)| {
            !matches!(entry, Entry::Told(told) if !told.late) && !had.has(*number)
        });
        let mut waits: BTreeSet<usize> = others.map(|(_, number)| number).collect();
        // ⚠ What is told of a turn names that and its files: it waits with the
        // turn. An older line says which one only by quoting it.
        let quotes = |line: &str| {
            waits
                .iter()
                .any(|number| match self.entries.get(number - 1) {
                    Some(Entry::Developer { text, .. }) => line.contains(&changes::quoted(text)),
                    _ => false,
                })
        };
        let of_those = self.entries.iter().zip(1..).filter(|(entry, number)| {
            let Entry::Told(told) = entry else {
                return false;
            };
            !told.late
                && !had.has(*number)
                && match told.asked {
                    Some(asked) => waits.contains(&asked),
                    // A note can quote anything.
                    None => !told.note && quotes(&told.line),
                }
        });
        let of_those: Vec<usize> = of_those.map(|(_, number)| number).collect();
        waits.extend(of_those);
        waits
    }

    /// Whose word `note` is, as the agent `id` may know it: the agent's whose it
    /// was where the developer made it theirs in a message kept from this one.
    pub(super) fn word_of<'n>(&self, note: &'n Note, id: &str) -> Option<&'n str> {
        let unknown = note.confirmed.is_some_and(|number| self.hides(number, id));
        let proposed = note.proposed.as_deref().filter(|_| unknown);
        note.by.as_deref().or(proposed)
    }

    /// Writes `row`, which is none of the chat's messages, and heeds it.
    pub(super) fn keep(&mut self, row: &Value) {
        self.heed(row);
        self.write(row);
    }

    /// Takes in what `row` says of the chat, a message or not.
    fn heed(&mut self, row: &Value) {
        self.hidden.heed(row);
        self.sessions.heed(row);
        if let (Some(id), Some(name)) = (text(row, "agent"), text(row, "name")) {
            self.names.insert(id.to_owned(), printable(name));
            self.called.insert((id.to_owned(), printable(name)));
            let colours = row.get("colours").and_then(Value::as_object);
            for (id, colour) in colours.into_iter().flatten() {
                if let Some(colour) = colour.as_u64().and_then(|one| usize::try_from(one).ok()) {
                    self.colours.entry(id.clone()).or_insert(colour);
                }
            }
        }
    }

    /// Keep recovery advice unless the screen already shows this success.
    pub(super) fn recovery_notice(&self, screen: &Output<'_, '_>) -> Option<String> {
        let change = self.change.clone()?.standing();
        if screen.live.is_some()
            && let Some(index) = change.received_at()
            && matches!(self.submitted.get(&index), Some(Some(_)))
        {
            return None;
        }
        Some(change.summary())
    }

    fn reopen(&mut self, bytes: &[u8]) -> Rows {
        let mut gaps = BTreeSet::new();
        let read = read_rows(bytes, |i| {
            gaps.insert(i);
        });
        self.recall(&read.rows, &gaps);
        read
    }

    /// Takes in the `rows` of a record, as when they were written.
    fn recall(&mut self, rows: &[Value], gaps: &BTreeSet<usize>) {
        let mut said = entries(rows).into_iter();
        let from = said.len().saturating_sub(REDRAWN);
        let mut handoff = None;
        for (at, row) in rows.iter().enumerate() {
            self.heed(row);
            if let Some(sent) = row.get("handoff") {
                handoff = Some(sent);
            }
            if speaks(row)
                && let Some(entry) = said.next()
            {
                let index = self.entries.len();
                if index >= from
                    && row.get("attempt").is_some()
                    && let Entry::Developer { to, text } = &entry
                {
                    self.submitted
                        .insert(index, submitted(rows, gaps, at, to, text));
                }
                self.add(entry, row, handoff);
            }
        }
        self.sessions.within(self.entries.len());
    }

    /// Whether it was to be written, and can be no more.
    pub(super) fn lost(&self) -> bool {
        self.recording && self.file.is_none()
    }

    /// Sending can proceed only once recovery can distinguish this step.
    pub(super) fn checkpoint(&mut self, line: &Value) -> Result<()> {
        self.write(line);
        self.synced()
    }

    pub(super) fn write(&mut self, line: &Value) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let mut line = line.clone();
        if let Some(fields) = line.as_object_mut() {
            fields.insert("at".to_owned(), json!(now()));
        }
        // In one piece, so that a crash leaves a whole line or its beginning.
        let line = format!("{line}\n");
        if let Err(why) = file.write_all(line.as_bytes()) {
            self.file = None;
            self.unwritten = Some(why.to_string());
        }
    }
}

impl Chat<'_> {
    /// `row`, of a message that says `said`, with what the chat is to keep of
    /// that; and what that is.
    pub(super) fn with_kept(&self, row: Value, said: &str, entry: &Entry) -> (Value, Found) {
        let person = matches!(entry, Entry::Developer { .. });
        let found = self
            .record
            .notes
            .reported(said, person, &|by| self.reworked(by, entry));
        let row = with(row, "kept", some(&found.kept));
        let row = with(row, "settled", some(&found.settled));
        let row = with(row, "confirmed", some(&found.confirmed));
        let row = with(row, "claimed", some(&found.claimed));
        let row = with(row, "again", some(&found.again));
        let row = with(row, "echoed", some(&found.echoed));
        (row, found)
    }

    /// Publish only numbered answers. One may span several blocks on the screen.
    pub(super) fn replies(&self, screen: &Output<'_, '_>) {
        if let Some(live) = screen.live {
            let record = &self.record;
            live.replies(record.entries.len(), |at| {
                record.from[at].reply(at + 1, &record.entries[at])
            });
        }
    }

    /// Draws the end of a reopened chat, from its record, and whether its agent,
    /// whose session `began` so, has seen that.
    pub(super) fn redraw(&mut self, screen: &mut Output<'_, '_>, began: &Began) -> Result<()> {
        let all = &self.record.entries;
        if all.is_empty() {
            return Ok(());
        }
        self.replies(screen);
        let from = all.len().saturating_sub(REDRAWN);
        let asked = all
            .iter()
            .filter(|entry| matches!(entry, Entry::Developer { .. }));
        let messages = changes::some(asked.count(), "message");
        screen.note(&if from == 0 {
            format!("(reopened: {messages} before this, and what came of them follows)")
        } else {
            format!("(reopened: {messages} before this; the last {REDRAWN} things said follow)")
        })?;
        for (index, entry) in all.iter().enumerate().skip(from) {
            let more = format!(" […cut; /thread {} shows it whole]", index + 1);
            let from = &self.record.from[index];
            let id = from.agent.as_deref().unwrap_or_default();
            match entry {
                Entry::Developer { to, text } => {
                    screen.asked_before(id, to, &cut_to(text, 300, &more), text)?;
                    if let (Some(live), Some(sent)) =
                        (screen.live, self.record.submitted.remove(&index))
                    {
                        match sent {
                            Some(sent) => {
                                live.sent(sent);
                            }
                            None => {
                                screen.note(&format!("({} · context not kept)", printable(to)))?
                            }
                        }
                    }
                }
                Entry::Agent { by, text, .. } => {
                    // ⚠ Its last line can be none of the agent's.
                    let said = from.words(text);
                    screen.said_before(id, by, &cut_to(said.trim_end(), 1_000, &more), said)?;
                    if !from.own.is_empty() {
                        screen.note(&from.own)?;
                    }
                }
                Entry::Told(told) if let Some(by) = &from.late => {
                    let (how, said) = told.line.split_once('\n').unwrap_or_default();
                    screen.note(&format!("({})", how.trim_end_matches(':')))?;
                    screen.said_before(id, by, &cut_to(said, 1_000, &more), said)?;
                }
                Entry::Told(told) => {
                    screen.note(&format!("({})", cut_to(&told.line, 1_000, &more)))?;
                }
            }
        }
        let seat = self.seat(self.current)?;
        if *began == Began::Again {
            let rest = match self.hand_over(seat) {
                Some(_) => ": what it missed goes with your next message",
                None => "",
            };
            let title = &seat.title;
            return screen.note(&format!(
                "({title} goes on in the session it had here{rest})"
            ));
        }
        if let Some(why) = how_begun(&seat.title, began) {
            screen.note(&why)?;
        }
        // There is nothing it is to know where all of that is kept from it.
        if self.hand_over(seat).is_none() {
            return Ok(());
        }
        screen.note("(the agent has not seen these: they go with your next message, shown first)")
    }
}

/// Match one attempt within its own journal entries. A retry starts a new
/// hand-off with its own edited context, even if the message is unchanged.
fn submitted(
    rows: &[Value],
    gaps: &BTreeSet<usize>,
    at: usize,
    to: &str,
    message: &str,
) -> Option<Handoff> {
    let line = &rows[at];
    let id = line.get("attempt")?.as_u64()?;
    let first = gaps.range(..=at).next_back().copied().unwrap_or(0);
    let last = gaps.range(at + 1..).next().copied().unwrap_or(rows.len());
    let before = &rows[first..at];
    let boundary =
        |v: &Value| v.get("handoff").is_some() || from_person(v) || v.get("reopened").is_some();
    let start = before.iter().rposition(boundary)?;
    let saved = before[start].get("handoff")?;
    if saved.get("id")?.as_u64()? != id
        || text(saved, "recipient")? != text(line, "to")?
        || text(saved, "message")? != message
    {
        return None;
    }
    let mut context = saved.get("context")?;
    let mut edited = saved
        .get("edited")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let matches = |v: &&Value| v.get("change").and_then(Value::as_u64) == Some(id);
    let mut sending = false;
    for row in before[start + 1..].iter().filter(matches) {
        if let Some(value) = row.get("context") {
            context = value;
            edited = true;
        }
        if let Some(stage) = text(row, "stage") {
            sending = stage == "sending";
        }
    }
    if !sending || !(context.is_null() || context.is_string()) {
        return None;
    }
    let mut sent = Handoff::new(
        text(line, "to")?,
        to,
        context.as_str(),
        message,
        edited,
        String::new(),
    );
    let mut after = rows[at + 1..last]
        .iter()
        .take_while(|row| !boundary(row))
        .filter(matches);
    let received = after.find_map(|row| match text(row, "stage")? {
        "received" => Some(true),
        "rejected" => Some(false),
        _ => None,
    });
    sent.finish(received);
    Some(sent)
}

/// The turns a record's rows hold, each signed as it was: the person's
/// to the agent they went to, by its name, and each agent's.
fn entries(rows: &[Value]) -> Vec<Entry> {
    let mut names: HashMap<&str, &str> = HashMap::new();
    for row in rows {
        if let (Some(id), Some(name)) = (text(row, "agent"), text(row, "name")) {
            names.entry(id).or_insert(name);
        }
    }
    let named = |id: &str| names.get(id).copied().unwrap_or(id).to_owned();
    rows.iter()
        .filter(|line| speaks(line))
        .filter_map(|line| {
            if let Some(told) = text(line, "told") {
                let names = read_paths(line.get("names"));
                return Some(Entry::Told(Told {
                    line: told.to_owned(),
                    // ⚠ What is told of files has the one only with the other.
                    note: names.is_empty() && text(line, "unnamed").is_some(),
                    names,
                    unnamed: text(line, "unnamed").unwrap_or(told).to_owned(),
                    asked: asked(line),
                    late: line.get("late").is_some(),
                }));
            }
            let said = text(line, "text")?.to_owned();
            let by = text(line, "by")?;
            if from_person(line) {
                return Some(Entry::Developer {
                    to: named(text(line, "to").unwrap_or("an agent")),
                    text: said,
                });
            }
            let list = |key: &str| {
                line.get(key)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
            };
            let unsaid = list("unsaid").filter_map(|change| {
                let how = How::deserialize(change.get("how")?).ok()?;
                Some((how, read_path(change.get("path")?)?))
            });
            Some(Entry::Agent {
                by: text(line, "signed").map_or_else(|| named(by), str::to_owned),
                text: told(&said, stopped(line)),
                silent: said.trim().is_empty(),
                files: list("files")
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                unsaid: unsaid.collect(),
            })
        })
        .collect()
}

/// The number of the message that `row`, of a line told, names a turn by.
pub(super) fn asked(row: &Value) -> Option<usize> {
    usize::try_from(row.get("asked")?.as_u64()?).ok()
}

/// How the turn that `line`, of a record, holds ended: null where its agent
/// did not say. An older one has nothing there of one that finished.
fn stopped(line: &Value) -> Option<&str> {
    match line.get("stopped") {
        Some(Value::Null) => None,
        said => Some(said.and_then(Value::as_str).unwrap_or("end_turn")),
    }
}

/// Whether a line of a record is an entry of the chat: something said in
/// it, or told of the files.
pub(super) fn speaks(line: &Value) -> bool {
    text(line, "told").is_some() || text(line, "by").is_some() && text(line, "text").is_some()
}

/// Whether a line of a record is a message of the person's: it says who it
/// went to, which an agent's turn does not, and an agent can have any id.
#[must_use]
pub fn from_person(line: &Value) -> bool {
    text(line, "by") == Some("developer") && line.get("to").is_some()
}

/// A record as its file holds it, for all that read one: the chat reopened,
/// the list of chats, `forget`, and the end of a chat no agent opened.
pub struct Rows {
    /// Each row that ended and reads as JSON, in order. ⚠ A damaged one that
    /// still reads is among them: a chat reopened goes on with what there is.
    pub rows: Vec<Value>,
    /// The rows that ended and are not as one is written, counted from one:
    /// each does not read, or is no object with something in it.
    pub damaged: Vec<usize>,
    /// Whether the last row was cut short, as a crash leaves one. ⚠ It lacks
    /// its newline, and is none of the rows however whole it looks.
    pub cut_short: bool,
}

/// What the file of a record `holds`. A row has ended once its newline is
/// written. One that a chat reopened marked with `!`, having found it cut
/// short, is passed over: it is neither a row nor damage.
#[must_use]
pub fn record_rows(holds: &[u8]) -> Rows {
    read_rows(holds, |_| {})
}

/// A lost row might have replaced or cleared a proposed context. Remember
/// the boundary in parsed entries, independently of physical line numbers.
fn read_rows(holds: &[u8], mut gap: impl FnMut(usize)) -> Rows {
    let mut read = Rows {
        rows: Vec::new(),
        damaged: Vec::new(),
        cut_short: false,
    };
    for (index, line) in holds.split_inclusive(|&byte| byte == b'\n').enumerate() {
        let Some(row) = line.strip_suffix(b"\n") else {
            read.cut_short = true;
            break;
        };
        if row.ends_with(b"!") {
            gap(read.rows.len());
            continue;
        }
        let whole = serde_json::from_slice::<Value>(row)
            .ok()
            .filter(|row| row.as_object().is_some_and(|fields| !fields.is_empty()));
        if whole.is_none() {
            read.damaged.push(index + 1);
            gap(read.rows.len());
        }
        // What is left of a damaged one, with a sign for each byte that is no text.
        let left = || serde_json::from_str(&String::from_utf8_lossy(row)).ok();
        if let Some(row) = whole {
            read.rows.push(row);
        } else if let Some(row) = left() {
            read.rows.push(row);
            gap(read.rows.len());
        }
    }
    read
}

/// The damaged rows of `read` that no chat reopened has said are.
fn newly_damaged(read: &Rows) -> Vec<usize> {
    let told = read.rows.iter().filter_map(|row| row.get("damaged"));
    let told = told.filter_map(Value::as_array).flatten();
    let told: BTreeSet<u64> = told.filter_map(Value::as_u64).collect();
    let new = read.damaged.iter().copied();
    new.filter(|&row| !told.contains(&(row as u64))).collect()
}

/// Before deletion every committed row must be readable. A crash may leave
/// a partial row at EOF or one marked with `!` by a subsequent reopen.
pub(super) fn before_deletion(path: &Path) -> Result<Vec<Value>> {
    let held = std::fs::read(path).context("could not read the chat's record")?;
    let held = record_rows(&held);
    if let Some(row) = held.damaged.first() {
        bail!("row {row} of the chat's record is damaged");
    }
    Ok(held.rows)
}

/// What an agent said in a turn, as a hand-over tells it: with how the turn
/// ended, when it did not end as the agent finishing, or that it did not say.
pub(super) fn told(said: &str, stopped: Option<&str>) -> String {
    let stopped = stopped.unwrap_or("it did not say why");
    if stopped == "end_turn" {
        return said.to_owned();
    }
    let mut told = said.trim_end().to_owned();
    if !told.is_empty() {
        told.push('\n');
    }
    told.push_str(&format!("(its turn ended: {stopped})"));
    told
}

/// A new file at `path` readable by its owner alone, in a folder only they
/// can open.
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    if let Some(dir) = path.parent() {
        crate::private_dir(dir)?;
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// `all`, where there are any.
fn some<T>(all: &[T]) -> Option<&[T]> {
    (!all.is_empty()).then_some(all)
}

/// `row` with `key` set to `value`, when there is one.
pub(super) fn with(mut row: Value, key: &str, value: Option<impl serde::Serialize>) -> Value {
    if let (Some(fields), Some(value)) = (row.as_object_mut(), value) {
        fields.insert(key.to_owned(), json!(value));
    }
    row
}

/// Now, in milliseconds since 1970.
pub(super) fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Now, in seconds since 1970.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row that ended and is not as one is written is damage, and is
    /// numbered as the file has it: a marked row before it counts. What
    /// still reads of it is kept for the chat that is reopened.
    #[test]
    fn a_damaged_row_is_numbered_and_read_as_far_as_it_can_be() {
        let (one, two) = (json!({ "chat": 1 }), json!({ "by": "fake" }));
        for (bad, left) in [
            ("broken", None),
            ("", None),
            ("{\"by\":", None),
            ("{}", Some(json!({}))),
            ("[1]", Some(json!([1]))),
            ("null", Some(Value::Null)),
        ] {
            let read = record_rows(format!("{one}\n{{\"cut!\n{bad}\n{two}\nbroken\n").as_bytes());
            assert_eq!(read.damaged, [3, 5], "{bad:?}");
            let rows: Vec<Value> = [Some(one.clone()), left, Some(two.clone())]
                .into_iter()
                .flatten()
                .collect();
            assert_eq!((read.rows, read.cut_short), (rows, false), "{bad:?}");
        }
        // A byte that is no text damages its row, which reads but for it.
        let read = record_rows(b"{\"text\":\"a\xf0b\"}\n");
        assert_eq!(read.damaged, [1]);
        assert_eq!(read.rows, [json!({ "text": "a\u{fffd}b" })]);
    }

    #[test]
    fn a_handoff_uses_its_final_context_and_never_crosses_a_damaged_row() {
        use crate::tui::{Interactive, Key};
        let saved = json!({"handoff":{"id":2,"recipient":"a","context":"private","message":"go"}});
        let edit = json!({"change":2,"context":"replacement"});
        let sending = json!({"change":2,"stage":"sending"});
        let attempt = json!({"by":"developer","to":"a","text":"go","attempt":2});
        let rejected = json!({"change":2,"stage":"rejected"});
        let reopened = |rows: &str| {
            let mut record = Record::default();
            record.reopen(rows.as_bytes());
            record.submitted.remove(&0).unwrap()
        };
        let record = |before: &str, after: &str| {
            reopened(&format!("{saved}\n{before}\n{sending}\n{attempt}\n{after}"))
        };
        let approved = json!({"change":2,"stage":"approved"});
        assert!(reopened(&format!("{saved}\n{approved}\n{attempt}\n")).is_none());
        for (field, value) in [
            ("id", json!(1)),
            ("recipient", json!("b")),
            ("message", json!("no")),
        ] {
            let mut other = saved.clone();
            other["handoff"][field] = value;
            let rows = format!("{other}\n{sending}\n{attempt}\n");
            assert!(reopened(&rows).is_none(), "different {field}");
        }
        assert!(record("damaged", "").is_none());
        assert!(record("cut!", "").is_none());
        for (context, result, status, shown) in [
            (edit.clone(), rejected.to_string(), "unknown", "replacement"),
            (edit, format!("{rejected}\n"), "rejected", "replacement"),
            (
                json!({"change":2,"context":null}),
                String::new(),
                "unknown",
                "message only",
            ),
        ] {
            let d = Interactive::new(std::time::Duration::ZERO);
            d.sent(record(&context.to_string(), &result).unwrap());
            d.frame(80, 20);
            d.key(Key::Details, std::time::Instant::now());
            d.frame(80, 20);
            d.key(Key::Text(' '), std::time::Instant::now());
            let rows = d.frame(80, 20).unwrap();
            let drawn = rows.iter().map(ToString::to_string).collect::<String>();
            assert!(drawn.contains(status) && !drawn.contains("private"));
            assert!(drawn.contains("▾ a") && drawn.contains(shown) && drawn.contains("  | go"));
        }
    }

    #[test]
    fn only_public_words_get_a_place_in_replies() {
        use crate::tui::{Interactive, Key};
        let mut record = Record::default();
        record.recall(&[
            json!({"by":"developer","to":"a","text":"request"}),
            json!({"by":"a","text":"","stopped":"cancelled"}),
            json!({"by":"a","text":"\t\u{202e}\u{1b} \n"}),
            json!({"told":"notice\nnot an answer"}),
            json!({"by":"a","signed":"A\u{1b}da","text":"ok\u{200b}","stopped":"error: private"}),
            json!({"told":"late\nunsigned","late":"a"}),
        ], &BTreeSet::new());
        let screen = Interactive::new(std::time::Duration::ZERO);
        screen.replies(6, |i| record.from[i].reply(i + 1, &record.entries[i]));
        screen.replies(6, |_| panic!("read twice"));
        screen.frame(80, 12);
        screen.key(Key::Replies, std::time::Instant::now());
        let rows = screen.frame(80, 12).unwrap();
        assert!(rows[2].to_string().starts_with("#5 Ada partial"));
        assert_eq!(rows[3].to_string(), "│ ok");
        assert_eq!(rows[4].to_string(), "");
        assert_eq!(rows[11].to_string(), "All 1/1");
    }

    /// A record that can no longer be written keeps why until it is told.
    #[test]
    fn a_record_that_cannot_be_written_says_why_once() {
        let (mut record, _) = Record::open(None, Path::new("/"));
        // Opened for reading, this very program refuses the write.
        let unwritable = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        record.file = Some(unwritable);
        record.write(&json!({ "by": "developer" }));
        assert!(record.file.is_none());
        assert!(record.unwritten.take().is_some());
        record.write(&json!({ "by": "developer" }));
        assert!(record.unwritten.is_none());
    }
}
