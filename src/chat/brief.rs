//! What an agent is sent to catch it up on what it missed: written from the
//! chat's record, with no model.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::Chat;
use super::changes;
use super::files::within;
use super::names::as_name;
use super::notes::{About, Note, Standing};
use super::record::Entry;
use super::screen::{Screen, lines};
use super::seats::{Seat, Seen};
use super::shorten::{PASSAGES, excerpt, loses_words, shortened, strongest};
use crate::snapshots::How;
use crate::snapshots::git::uncommitted;
use crate::text::on_one_line;
use crate::text::{cut_to, printable};

/// The most lines of one list a hand-over holds.
const BRIEFED: usize = 50;

/// How much of what was said a hand-over holds, in characters: of all the
/// messages, and of one that is told whole. What it leaves out is in the copy
/// of the chat its agent can read.
const BUDGET: usize = 40_000;
const WHOLE: usize = 16_000;

/// How much of an answer is told where there is room for no more.
const BEGINNING: usize = 200;

/// What is counted for the line that a message is told under.
const LABEL: usize = 40;

/// The most of a line of the chat's own that a hand-over tells: the copy has
/// all of it.
const LINE: usize = 2_000;

/// How much a hand-over holds of what the agents say stands, in characters:
/// what the person keeps goes whatever it takes.
const NOTED: usize = 12_000;

/// The most notes a hand-over tells that no longer stand, or are done, and of
/// those that one took the place of: the copy has every one.
const PAST: usize = 10;
const CORRECTED: usize = 3;

/// What stands for the name of a file that is not to be named.
const PRIVATE: &str = "a private or Git-ignored file, not named here";

/// What an agent new to the chat is told of how to have something kept.
const LABELS: &str = "Put a constraint, a decision, an approach you reject, an open question or a \
                      to-do on a line of its own that begins with `Constraint:`, `Decision:`, \
                      `Rejected:`, `Open question:` or `To do:`, with the reason in that line \
                      or on a `Reason:` line below it. Mark finished work with `Done:`. Use \
                      `Done 3:` for task 3 or `Answered 3:` for question 3. The chat \
                      keeps those lines for whoever works next. `Decision 3:` corrects \
                      the one with that number. Only the developer sets the objective.";

impl Chat<'_> {
    /// What `seat` would be sent to catch up on what it missed: built from
    /// the record, with no model. None when it has missed nothing.
    pub(super) fn hand_over(&self, seat: &Seat) -> Option<String> {
        self.hand_over_to(&seat.id, &seat.standing.seen, &[], false)
    }

    /// What the agent `id`, which knows `seen` of the chat, has missed and is
    /// not told, by their places in the record: they are kept from it.
    pub(super) fn held_back(&self, id: &str, seen: &Seen) -> Vec<usize> {
        let missed = (0..self.record.entries.len()).filter(|index| !seen.knows(*index));
        missed
            .filter(|index| self.record.hides(index + 1, id))
            .collect()
    }

    /// Whether the agent of `seat` is to be told something now that another was
    /// asked or said, and that it was never sent: its own it knows, or may.
    pub(super) fn tells_of_others(&self, seat: &Seat) -> bool {
        let missed = self.record.entries.iter().enumerate();
        let mut missed = missed.filter(|(index, _)| {
            !seat.standing.has(*index) && !self.record.hides(index + 1, &seat.id)
        });
        missed.any(|(index, entry)| match entry {
            Entry::Developer { .. } | Entry::Agent { .. } => true,
            Entry::Told(told) => told.late || self.pins_of_another(seat, index + 1),
        })
    }

    /// Whether the line `number` of the chat, which is not kept from the agent of
    /// `seat`, pins what another was asked or said. ⚠ It may know that message by
    /// its beginning alone, and is told it whole from there on.
    fn pins_of_another(&self, seat: &Seat, number: usize) -> bool {
        let mut notes = self.record.notes.all().iter();
        notes.any(|note| {
            let pins = note.kept == number && note.is_message() && note.stands();
            let entry = self.record.entries.get(note.source().wrapping_sub(1));
            let another = match entry {
                Some(Entry::Developer { to: name, .. } | Entry::Agent { by: name, .. }) => {
                    *name != seat.title
                }
                _ => false,
            };
            pins && another
        })
    }

    /// What the agent `id`, which knows `seen` of the chat, would be sent to
    /// catch up, the message of the entries `again` then being sent to it once
    /// more: it may have it already where that is `uncertain`. ⚠ Printable as it
    /// is: what is shown is what is sent.
    pub(super) fn hand_over_to(
        &self,
        id: &str,
        seen: &Seen,
        again: &[usize],
        uncertain: bool,
    ) -> Option<String> {
        let record = &self.record;
        let told = |index: usize| {
            // The message sent again comes after this, and once.
            seen.knows(index) || again.contains(&index)
        };
        let missed = record.entries.iter().enumerate();
        let missed = missed.filter(|(index, _)| !told(*index));
        let (left_out, missed): (Vec<_>, Vec<_>) =
            missed.partition(|(index, _)| record.hides(index + 1, id));
        let missed: Vec<(usize, &Entry)> = missed
            .into_iter()
            .map(|(index, entry)| (index + 1, entry))
            .collect();
        let shapes = shapes(&missed, BUDGET);
        // A private update can close an item this session knows. A public
        // retirement can also fall out of both the history and the notes.
        let mut retired = String::new();
        let mut omitted = BTreeSet::new();
        if record.notes.changed > seen.through {
            for note in record.notes.all() {
                if note.since <= seen.through
                    || !seen.knows(note.kept - 1)
                    || record.withholds(note, id)
                {
                    continue;
                }
                if !record.hides(note.since, id) {
                    if note.put_aside()
                        && matches!(note.about, About::Pinned | About::Decision)
                        && missed
                            .binary_search_by_key(&note.since, |(n, _)| *n)
                            .is_ok_and(|at| !matches!(shapes[at], Shape::Whole))
                    {
                        omitted.insert(note.id);
                    }
                    continue;
                }
                let status = match note.standing {
                    Standing::Settled(_) => format!("is {}", note.done()),
                    Standing::Replaced(_) | Standing::Dropped => "no longer stands".to_owned(),
                    Standing::Stands => continue,
                };
                retired.push_str(&format!("\nNote {} {status}.\n", note.id));
            }
        }
        let pending = seen.own.iter().any(|&index| {
            matches!(record.entries.get(index), Some(Entry::Agent { unsaid, .. }) if !unsaid.is_empty())
                && !record.hides(index + 1, id)
        });
        if missed.is_empty() && !pending && !uncertain && retired.is_empty() {
            return None;
        }
        let mut text = String::from(
            "(From Telmoni, the terminal chat you are in. What was said and done in it that \
             this session of yours did not see is below, told to you: other agents' work is \
             theirs, not yours. A line behind > is quoted, and #4 is the fourth message of the \
             chat. The developer's message follows this note.)\n",
        );
        if uncertain {
            text.push_str(
                "\nThe developer's message may have reached you before: it was sent, and how far \
                 it got is not known. Check what is already done before doing it again.\n",
            );
        }
        text.push_str(&retired);
        if missed.is_empty() && !pending {
            return Some(text);
        }
        let numbers = missed.iter().map(|(number, _)| *number).collect();
        let asked = missed
            .iter()
            .filter_map(|(_, entry)| match entry {
                Entry::Told(told) => told.asked,
                _ => None,
            })
            .collect();
        let (files, restored) = self.file_news(id, seen, &numbers, &asked);
        if seen.nothing() {
            text.push_str(&format!("\n{LABELS}\n"));
        }
        // /include can reveal an old pin without creating a new note.
        let included = missed
            .first()
            .is_some_and(|(number, _)| *number <= seen.through);
        if seen.nothing() || record.notes.changed > seen.through || included {
            let updated = self.updated_notes(&numbers, &restored, seen);
            text.push_str(&self.what_stands(id, Some(&updated), omitted));
        }
        if seen.nothing()
            && let Some(task) = self.task(id, told)
        {
            text.push_str(&task);
        }
        if !missed.is_empty() {
            text.push_str(if seen.nothing() {
                "\nWhat has happened in the chat, in order:\n"
            } else {
                "\nWhat happened since you last spoke, in order:\n"
            });
            text.push_str(&self.told_of(&missed, &shapes, id, false));
        }
        let copy = self.copy_of(id).filter(|path| path.is_file());
        let new = left_out.iter().filter(|(index, _)| *index >= seen.through);
        let new = new.count();
        if new > 0 {
            text.push_str(&format!(
                "({} left out here: the developer keeps {} from you)\n",
                changes::some(new, "message"),
                if new == 1 { "it" } else { "them" }
            ));
        }
        text.push_str(&files);
        if let Some(path) = copy {
            text.push_str(&format!(
                "\nThe whole chat, as far as you may read it, is in {}, each message under its \
                 number, on a line that begins with `- #` and that number. Read it when you need \
                 an earlier one rather than guessing; what was decided there stands unless it \
                 says otherwise above, or the developer reopens it.\n",
                path.display()
            ));
        }
        Some(lines(&text))
    }

    /// Files in missed replies and turns affected by an undo or redo. Return
    /// the latter replies' numbers too, to update the work linked to them.
    fn file_news(
        &self,
        id: &str,
        seen: &Seen,
        missed: &BTreeSet<usize>,
        asked: &BTreeSet<usize>,
    ) -> (String, BTreeSet<usize>) {
        let (mut files, mut unsaid) = (BTreeMap::new(), BTreeMap::new());
        let mut restored = BTreeSet::new();
        let (mut turn, mut question) = (0, 0);
        for (index, entry) in self.record.entries.iter().enumerate() {
            let number = index + 1;
            match entry {
                Entry::Developer { .. } => {
                    turn += 1;
                    question = number;
                }
                Entry::Agent {
                    by,
                    files: said,
                    unsaid: others,
                    ..
                } => {
                    let changed = asked.contains(&question);
                    let tell = missed.contains(&number) || changed;
                    let tell_others = tell || (!others.is_empty() && seen.own.contains(&index));
                    // On undo an earlier edit by the same agent can remain.
                    // Count it without bringing unrelated files back.
                    if !tell_others && asked.is_empty() {
                        continue;
                    }
                    if self.record.hides(number, id) {
                        continue;
                    }
                    if changed {
                        restored.insert(number);
                    }
                    let by = as_name(by);
                    if tell || !asked.is_empty() {
                        for file in said {
                            let back = self.files.back_as(turn, Path::new(file)).is_some();
                            list(&mut files, (file, by.clone()), back, tell);
                        }
                    }
                    for (how, path) in others {
                        let back = self.files.is_back(turn, path);
                        list(&mut unsaid, (*how, path, by.clone()), back, tell_others);
                    }
                }
                Entry::Told(_) => {}
            }
        }
        let mut text = some_of(
            "Files the agents changed in this chat; read them in the checkout:",
            &in_order(files),
            // ⚠ The next agent is told to read these: one that may hold a
            // secret, or that Git ignores, is told of and never named.
            |((file, by), back)| match self.files.private(Path::new(file)) {
                true => format!("- {PRIVATE} (by {by})"),
                // ⚠ On one line, or a name could be a line of its own.
                false => format!("- {} (by {by}{})", on_one_line(file), since(*back)),
            },
        );
        text.push_str(&some_of(
            "Files that changed while an agent worked, in ways it did not report: a command it \
             ran, the developer or another program may have changed them:",
            &in_order(unsaid),
            |((how, path, by), back)| match self.files.private(path) {
                true => format!("- {PRIVATE} (while {by} worked)"),
                false => format!(
                    "- {} (while {by} worked{})",
                    changes::told(*how, path),
                    since(*back)
                ),
            },
        ));
        if seen.nothing() {
            text.push_str(&some_of(
                "Uncommitted changes in the checkout now (git status --short, but for private files):",
                &uncommitted(self.place.cwd, self.files.environment()),
                String::clone,
            ));
        }
        (text, restored)
    }

    /// The task as the developer first put it, as an agent new to the chat is
    /// told it: none before their first message, where it is `told` or kept
    /// from the agent `id`, or where they have said since what the chat is
    /// for. ⚠ Also where that was reached, or taken off: it is no task then.
    /// ⚠ What it settled that no longer stands is said below it: quoted alone,
    /// a decision that was corrected would read as part of the task.
    fn task(&self, id: &str, told: impl Fn(usize) -> bool) -> Option<String> {
        let mut notes = self.record.notes.all().iter();
        if notes.any(|note| note.about == About::Objective && !self.record.withholds(note, id)) {
            return None;
        }
        let mut entries = self.record.entries.iter().enumerate();
        let first = entries.find_map(|(index, entry)| match entry {
            Entry::Developer { text, .. } => Some((index, text)),
            _ => None,
        });
        let kept = |index: usize| told(index) || self.record.hides(index + 1, id);
        let (index, text) = first.filter(|(index, _)| !kept(*index))?;
        Some(format!(
            "\nThe task, as the developer first put it:\n{}\n{}",
            cut(text, 2_000),
            self.no_longer(index + 1, id)
        ))
    }

    /// Select changes before shortening. Repeating every pin here could
    /// restore a reply the developer edited out of an earlier hand-over.
    fn updated_notes(
        &self,
        missed: &BTreeSet<usize>,
        restored: &BTreeSet<usize>,
        seen: &Seen,
    ) -> BTreeSet<usize> {
        let notes = &self.record.notes;
        let mut updated = BTreeSet::new();
        for &number in missed {
            for note in notes.proposals(number) {
                if !note.is_message() {
                    updated.insert(note.id);
                }
            }
        }
        for note in notes.all() {
            let work = match note.standing {
                Standing::Settled(by) => Some(by),
                Standing::Stands if note.about == About::Done => Some(note.source()),
                Standing::Stands => note.claimed.as_ref().map(|(by, _)| *by),
                _ => None,
            };
            if missed.contains(&note.kept)
                || missed.contains(&note.since)
                || note.confirmed.is_some_and(|by| missed.contains(&by))
                || work.is_some_and(|by| missed.contains(&by) || restored.contains(&by))
                || (note.put_aside() && note.since > seen.through && !seen.knows(note.since - 1))
            {
                updated.insert(note.id);
            }
        }
        updated
    }

    /// The hand-over gives the updated notes with their correction history.
    /// The agent's copy has every visible note and no length limit.
    fn what_stands(
        &self,
        id: &str,
        updated: Option<&BTreeSet<usize>>,
        mut omitted: BTreeSet<usize>,
    ) -> String {
        let record = &self.record;
        let whole = updated.is_none();
        let last = |most: usize| if whole { usize::MAX } else { most };
        let all = record.notes.all().iter();
        let all = all.filter(|note| updated.is_none_or(|ids| ids.contains(&note.id)));
        let all: Vec<&Note> = all.filter(|note| !record.withholds(note, id)).collect();
        let mut told = Vec::new();
        let mut replaced = BTreeSet::new();
        let mut mentioned = Vec::new();
        for note in all.iter().filter(|note| note.stands()) {
            let mut text = self.note_told(note, id, whole);
            let before = record.notes.before(note).into_iter();
            let before: Vec<&Note> = before.filter(|one| !record.withholds(one, id)).collect();
            // Even a shortened quotation can lack the line that corrected
            // a decision. Check the whole chain before cutting its history.
            let needed = before.iter().any(|one| omitted.contains(&one.id));
            for one in before.iter().take(last(CORRECTED)) {
                if omitted.contains(&one.id) {
                    mentioned.push((one.id, note.id));
                }
                text.push_str(&format!(
                    "  It took the place of {}",
                    self.bare_note(one, id, whole)
                ));
            }
            text.push_str(&in_the_copy(
                before.len().saturating_sub(last(CORRECTED)),
                "earlier correction",
                "  ",
            ));
            replaced.extend(before.iter().map(|one| one.id));
            told.push((*note, text, needed));
        }
        let mut left = last(NOTED);
        let mut out = BTreeSet::new();
        // Give those corrections room before unrelated proposals. Keep
        // newest first within each group and print in the original order.
        let proposals = |needed| {
            told.iter().rev().filter(move |(note, _, first)| {
                *first == needed && record.word_of(note, id).is_some()
            })
        };
        for (note, text, _) in proposals(true).chain(proposals(false)) {
            match left.checked_sub(text.chars().count()) {
                Some(more) => left = more,
                None => {
                    left = 0;
                    out.insert(note.id);
                }
            }
        }
        let mut text = String::new();
        for about in About::ALL {
            let of = told.iter().filter(|(note, ..)| note.about == about);
            let mut of = of.filter(|(note, ..)| !out.contains(&note.id)).peekable();
            if of.peek().is_some() {
                text.push_str(&format!("{}:\n", about.heading()));
            }
            text.extend(of.map(|(_, told, _)| told.as_str()));
        }
        if !out.is_empty() {
            text.push_str(&format!(
                "({} that agents gave left out here for want of room: the copy of the chat has \
                 them all)\n",
                changes::some(out.len(), "earlier note")
            ));
        }
        // What was done, with the message it was done by: ⚠ without it where
        // that message is kept from this agent. Left out, the note would read
        // as open where it was first said.
        let over = all.iter().filter_map(|note| match note.standing {
            Standing::Settled(by) => {
                let visible = !record.hides(by, id) && !record.hides(note.since, id);
                Some((*note, visible.then_some(by)))
            }
            _ => None,
        });
        let mut over: Vec<(&Note, Option<usize>)> = over.collect();
        over.sort_by_key(|(note, _)| note.since);
        if !over.is_empty() {
            text.push_str("Done or answered:\n");
        }
        let earlier = over.len().saturating_sub(last(PAST));
        text.push_str(&in_the_copy(earlier, "earlier one", ""));
        for (note, by) in over.iter().skip(earlier) {
            let said = self.bare_note(note, id, whole);
            let how = match by {
                Some(by) => self.done_by(note, *by),
                None => note.done().to_owned(),
            };
            text.push_str(&format!("- {} [{how}]\n", said.trim_end()));
        }
        // ⚠ One whose place was taken by what is kept from this agent as well.
        let gone =
            |note: &&&Note| note.put_aside() && !note.is_message() && !replaced.contains(&note.id);
        let mut gone: Vec<_> = all.iter().filter(gone).collect();
        gone.sort_by_key(|note| note.since);
        if !gone.is_empty() {
            text.push_str("No longer standing, whatever is said of it below:\n");
        }
        let earlier = gone.len().saturating_sub(last(PAST));
        text.push_str(&in_the_copy(earlier, "earlier one", ""));
        for note in gone.iter().skip(earlier) {
            omitted.remove(&note.id);
            text.push_str(&format!("- {}", self.bare_note(note, id, whole)));
        }
        // A replacement's history only counts if the replacement made it in.
        for (old, by) in mentioned {
            if !out.contains(&by) {
                omitted.remove(&old);
            }
        }
        for old in omitted {
            text.push_str(&format!("Note {old} no longer stands.\n"));
        }
        if text.is_empty() {
            return text;
        }
        format!(
            "\nWhat stands in this chat, whoever works in it: each has its number, and the \
             message it is from. Keep to what the developer says. What an agent says is only \
             proposed until the developer confirms it.\n{text}"
        )
    }

    /// The files the message `number`, an agent's, changed: each once, by
    /// its path here, however often and by whatever name it was changed. ⚠ As
    /// the record has it: what was put back since was still changed by it.
    pub(super) fn changed_by(&self, number: usize) -> Vec<Changed> {
        self.record
            .entries
            .get(number.wrapping_sub(1))
            .map_or_else(Vec::new, |entry| self.changes_in(entry))
    }

    fn changes_in(&self, entry: &Entry) -> Vec<Changed> {
        let Entry::Agent { files, unsaid, .. } = entry else {
            return Vec::new();
        };
        let cwd = self.place.cwd;
        let whole = cwd.canonicalize().ok();
        let said = files.iter().map(|file| (Path::new(file), None));
        let others = unsaid
            .iter()
            .map(|(how, path)| (path.as_path(), Some(*how)));
        let (mut at, mut changed) = (BTreeMap::new(), Vec::<Changed>::new());
        for (path, how) in said.chain(others) {
            let here = within(cwd, whole.as_deref(), path);
            let path = here.unwrap_or_else(|| path.to_owned());
            let next = changed.len();
            match changed.get_mut(*at.entry(path.clone()).or_insert(next)) {
                Some(known) => {
                    known.said |= how.is_none();
                    known.unsaid = known.unsaid.or(how);
                }
                None => changed.push(Changed {
                    path,
                    said: how.is_none(),
                    unsaid: how,
                }),
            }
        }
        changed
    }

    /// Where a note is from, by the number of that message: with how many
    /// files it changed, where it is an agent's and changed any. ⚠ Their names
    /// are told where the message is, to whom that may be.
    pub(super) fn came_from(&self, from: usize) -> String {
        match self.changed_by(from).len() {
            0 => format!("#{from}"),
            changed => format!("#{from}, {} changed", changes::some(changed, "file")),
        }
    }

    /// How `note` came to be done, or answered: by the message `by`, or as
    /// the developer marked it there.
    pub(super) fn done_by(&self, note: &Note, by: usize) -> String {
        let done = note.done();
        match self.record.entries.get(by.wrapping_sub(1)) {
            Some(Entry::Told(told)) if !told.late && note.since == by => {
                format!("marked {done} in #{by}")
            }
            _ => format!("{done} by {}{}", self.came_from(by), self.undone_work(by)),
        }
    }

    /// The completion is historical. Only the file changes can be undone,
    /// and a partial undo need not have touched this particular task.
    fn undone_work(&self, number: usize) -> String {
        let (back, all) = self.undone_files(number);
        match (back.len(), all) {
            (0, _) => String::new(),
            (n, all) if n == all => "; file changes undone, check the work".to_owned(),
            (n, all) => format!("; {n} of {all} file changes undone, check the work"),
        }
    }

    /// A repeated report is new evidence only if the turn changed every
    /// file still undone from the original report.
    pub(super) fn reworked(&self, number: usize, entry: &Entry) -> bool {
        let (back, _) = self.undone_files(number);
        if back.is_empty() {
            return false;
        }
        let Some(step) = &self.files.latest else {
            return false;
        };
        let changed: BTreeSet<_> = self
            .changes_in(entry)
            .into_iter()
            .map(|file| {
                if file.said
                    && let Some(target) = step.aliases.get(&file.path)
                {
                    return target.clone();
                }
                file.path
            })
            .collect();
        back.iter().all(|path| changed.contains(path))
    }

    fn undone_files(&self, number: usize) -> (Vec<PathBuf>, usize) {
        let files = self.changed_by(number);
        if files.is_empty() {
            return (Vec::new(), 0);
        }
        let turn = self
            .record
            .entries
            .iter()
            .take(number)
            .filter(|entry| matches!(entry, Entry::Developer { .. }))
            .count() as u64;
        let all = files.len();
        let back = files
            .into_iter()
            .filter_map(|file| {
                if file.said {
                    self.files.back_as(turn, &file.path).cloned()
                } else {
                    self.files.is_back(turn, &file.path).then_some(file.path)
                }
            })
            .collect();
        (back, all)
    }

    /// What remains of a completion reported by an agent, where visible.
    pub(super) fn progress(&self, note: &Note, id: Option<&str>) -> String {
        if note.about == About::Done && note.stands() {
            return self.undone_work(note.source());
        }
        if note.stands()
            && let Some((number, claim)) = note.claim()
            && !id.is_some_and(|id| self.record.hides(number, id))
        {
            return format!(" ({claim}{})", self.undone_work(number));
        }
        String::new()
    }

    /// All that goes before `message`, the developer's, to the agent `id`, whose
    /// `seat` it is where it has one: in one text what it `missed`, and what it
    /// is told of the message itself. And how much of the record it knows with
    /// that: none where what it missed waits for another message. ⚠ An agent
    /// takes a command of its own only where a message begins with it: nothing
    /// goes before one.
    pub(super) fn before(
        &self,
        id: &str,
        seat: Option<&Seat>,
        missed: Option<String>,
        message: &str,
    ) -> (Option<String>, Option<usize>) {
        let through = Some(self.record.entries.len());
        if seat.is_some_and(|seat| seat.takes(message)) {
            return (None, through.filter(|_| missed.is_none()));
        }
        let Some(again) = self.says_again(id, message) else {
            return (missed, through);
        };
        let missed = missed.map(|missed| format!("{missed}\n"));
        let before = format!("{}{again}\n", missed.unwrap_or_default());
        (Some(before), through)
    }

    /// What the agent `id` is told before `message`, the developer's, where
    /// that says again what no longer stands: the chat keeps none of it.
    fn says_again(&self, id: &str, message: &str) -> Option<String> {
        let notes = &self.record.notes;
        let again = notes.found(message, true).again;
        let again = again.iter().filter_map(|old| notes.get(*old));
        let again: Vec<String> = again
            .map(|old| {
                if self.record.withholds(old, id) {
                    return "something again that no longer stands".to_owned();
                }
                let now = notes.in_place_of(old);
                let now = now.filter(|now| !self.record.withholds(now, id));
                let now = now.map(|now| format!(": {} took its place", now.id));
                format!(
                    "{} {} again, which no longer stands{}",
                    old.one(),
                    old.id,
                    now.unwrap_or_default()
                )
            })
            .collect();
        (!again.is_empty()).then(|| {
            format!(
                "(From Telmoni: the developer's message below says {}. The chat keeps what \
                 stands, and has told the developer so.)",
                again.join("; ")
            )
        })
    }

    /// A note in a line of its own, behind its number, whose word it is and
    /// where from, as the agent `id` is told it: what an agent said at length
    /// by its beginning and its end, but for the copy, which has it `whole`.
    fn bare_note(&self, note: &Note, id: &str, whole: bool) -> String {
        if note.is_message() {
            return format!("{}: #{}, whole\n", note.id, note.source());
        }
        let from = format!(" ({})", self.came_from(note.source()));
        let by = self.record.word_of(note, id);
        let text = note.as_told(whole || by.is_none());
        let progress = self.progress(note, Some(id));
        if let Some(by) = by {
            return format!(
                "{}, said by {}{from}: {text}{progress}\n",
                note.id,
                as_name(by)
            );
        }
        format!("{}{from}: {text}{progress}\n", note.id)
    }

    /// A note that stands, as an agent is told it. ⚠ A message that is pinned
    /// is told with what became of what it settled: under a pin that would
    /// seem to stand.
    fn note_told(&self, note: &Note, id: &str, whole: bool) -> String {
        let from = note.from.and_then(|number| {
            let entry = self.record.entries.get(number.checked_sub(1)?)?;
            Some((number, entry))
        });
        let Some((number, entry)) = from.filter(|_| note.is_message()) else {
            let mut line = format!("- {}", self.bare_note(note, id, whole));
            if matches!(
                self.record.entries.get(note.kept.wrapping_sub(1)),
                Some(Entry::Told(_))
            ) {
                line.push_str(&self.no_longer(note.kept, id));
            }
            return line;
        };
        let (by, said) = match entry {
            Entry::Developer { text, .. } => ("the developer".to_owned(), text.clone()),
            Entry::Agent { by, text, .. } => (as_name(by), text.clone()),
            // ⚠ Whatever it names may be private by now.
            Entry::Told(told) => {
                let line = self.record.told_to(id, number, told, true);
                ("Telmoni".to_owned(), line)
            }
        };
        format!(
            "- {}: #{number}, by {by}, whole:\n{}\n{}",
            note.id,
            quote(&cut(&said, WHOLE)),
            self.no_longer(number, id)
        )
    }

    /// `entries`, by their numbers, as the agent `id` is told them, in order, a
    /// line each and what each said in its shape: a line of the chat's own
    /// `whole`, for the copy, or as much as a hand-over tells of one.
    fn told_of(
        &self,
        entries: &[(usize, &Entry)],
        shapes: &[Shape],
        id: &str,
        whole: bool,
    ) -> String {
        let named = entries.iter().filter_map(|(_, entry)| match entry {
            Entry::Told(told) => Some(told.names.iter().cloned()),
            _ => None,
        });
        // ⚠ A file can have become private since it was told of.
        let private = self.files.private_of(named.flatten().collect());
        let mut text = String::new();
        let mut out: Option<(usize, usize)> = None;
        let more = |text: &mut String, out: &mut Option<(usize, usize)>| {
            if let Some((first, last)) = out.take() {
                let range = match first == last {
                    true => format!("#{first} is"),
                    false => format!("#{first} to #{last} are"),
                };
                text.push_str(&format!("- {range} left out here for want of room\n"));
            }
        };
        for ((number, entry), shape) in entries.iter().zip(shapes) {
            if matches!(shape, Shape::Out) {
                out = Some((out.map_or(*number, |(first, _)| first), *number));
                continue;
            }
            more(&mut text, &mut out);
            text.push_str(&format!("- #{number} "));
            match (entry, shape) {
                (Entry::Told(told), _) => {
                    let private = !told.names.is_disjoint(&private);
                    let line = self.record.told_to(id, *number, told, private);
                    let line = if whole { line } else { cut(&line, LINE) };
                    text.push_str(&format!("{line}\n"));
                }
                (Entry::Developer { to, text: said }, shape) => {
                    let to = as_name(to);
                    text.push_str(&match shape {
                        Shape::Short(short, left) => format!(
                            "The developer, to {to}, in short ({}):\n{}\n",
                            left_out(*left),
                            quote(short)
                        ),
                        Shape::Beginning => {
                            format!("The developer, to {to}: {}\n", cut(said, BEGINNING))
                        }
                        _ => format!("The developer, to {to}: {said}\n"),
                    });
                }
                (
                    Entry::Agent {
                        by,
                        text: said,
                        silent: true,
                        ..
                    },
                    shape,
                ) => {
                    let how = match shape {
                        Shape::Short(short, _) => on_one_line(short.trim()),
                        Shape::Beginning => cut(&on_one_line(said.trim()), BEGINNING),
                        _ => on_one_line(said.trim()),
                    };
                    let nothing = format!("{} said nothing {how}", as_name(by));
                    text.push_str(&format!("{}\n", nothing.trim_end()));
                }
                (Entry::Agent { by, text: said, .. }, shape) => {
                    let by = as_name(by);
                    text.push_str(&match shape {
                        Shape::Short(short, left) | Shape::Excerpt(short, left) => {
                            let how = if matches!(shape, Shape::Excerpt(..)) {
                                "selected lines"
                            } else {
                                "in short"
                            };
                            format!(
                                "{by} answered, {how} ({}):\n{}\n",
                                left_out(*left),
                                quote(short)
                            )
                        }
                        Shape::Beginning => {
                            let first = said.lines().find(|line| !line.trim().is_empty());
                            let first = cut(first.unwrap_or(""), BEGINNING);
                            format!("{by} answered, beginning: {first}\n")
                        }
                        _ => format!("{by} answered, in full:\n{}\n", quote(said)),
                    });
                }
            }
            text.push_str(&self.no_longer(*number, id));
        }
        more(&mut text, &mut out);
        text
    }

    /// What is said below the message `number` where something it settled no
    /// longer stands, or it said such a thing again: read there alone it would
    /// seem to stand. What took its place is named to the agent `id` where
    /// that is told of it.
    fn no_longer(&self, number: usize, id: &str) -> String {
        let gone = self.record.notes.gone_of(number).map(|(note, by, again)| {
            if self.record.withholds(note, id) {
                return if again {
                    "  (⚠ It repeats something that no longer stands.)\n".to_owned()
                } else {
                    "  (⚠ Something in this message no longer stands.)\n".to_owned()
                };
            }
            let by = by.filter(|by| !self.record.withholds(by, id));
            format!("  {}\n", no_longer_stands(note, by, again))
        });
        let proposals = self
            .record
            .notes
            .proposals(number)
            .filter(|note| !self.record.withholds(note, id))
            .map(|note| {
                format!(
                    "  This proposed a change to note {}. It did not change the note.\n",
                    note.id
                )
            });
        gone.chain(proposals).collect()
    }

    /// The chat as the agent `id` may read it, whole: all but what is kept
    /// from it and what it is yet to be told, each message under its number.
    pub(super) fn as_read_by(&mut self, id: &str) -> String {
        let numbers = 1..=self.record.entries.len();
        let kept = numbers.filter(|number| self.record.hides(*number, id));
        let kept = kept.count();
        let waiting = self.record.waiting_for(id);
        // ⚠ Notes, marks and pins that come of a message wait with it.
        self.record.hidden.wait_for(waiting);
        let text = self.copy_for(id, kept);
        self.record.hidden.wait_for(BTreeSet::new());
        text
    }

    /// [`Self::as_read_by`], the messages that are to wait being kept from the
    /// agent for now, beside the `kept` ones the developer excluded.
    fn copy_for(&self, id: &str, kept: usize) -> String {
        let all = self.record.entries.iter().enumerate();
        let all = all.map(|(index, entry)| (index + 1, entry));
        let may: Vec<(usize, &Entry)> = all
            .filter(|(number, _)| !self.record.hides(*number, id))
            .collect();
        let whole: Vec<Shape> = may.iter().map(|_| Shape::Whole).collect();
        let waits = self.record.entries.len() - may.len() > kept;
        let mut text = String::from(
            "The chat you are in, written by Telmoni for you to read: every message under its \
             number. A line behind > is quoted. Telmoni writes this anew as the chat goes on.\n",
        );
        if kept > 0 {
            text.push_str(&format!(
                "The developer keeps {} from you: the numbers left out here.\n",
                changes::some(kept, "message")
            ));
        }
        if waits {
            text.push_str(
                "What others were asked and said since you last spoke is not here yet: the \
                 developer decides what you are told of it.\n",
            );
        }
        text.push_str(&self.what_stands(id, None, BTreeSet::new()));
        text.push_str("\nWhat has happened in the chat, in order:\n");
        text.push_str(&self.told_of(&may, &whole, id, true));
        lines(&text)
    }

    /// Shows what the agent called `name` would be sent if the chat moved to
    /// it now.
    pub(super) fn brief(&mut self, screen: &mut Screen<'_, '_>, name: &str) -> Result<()> {
        // What changed in the files outside a turn is part of what is sent.
        self.look(screen)?;
        let (slot, id, called) = if name.is_empty() {
            (Some(self.current), String::new(), String::new())
        } else {
            match self.resolve(screen, name)? {
                Some(target) => (self.slot_of(&target.id), target.id, target.name),
                None => return Ok(()),
            }
        };
        let (id, seen, title) = match slot.and_then(|slot| self.seat(slot).ok()) {
            Some(seat) => {
                let seen = seat.standing.seen.clone();
                (seat.id.clone(), seen, seat.title.clone())
            }
            // Not started yet: it would be told of all that the session it
            // had here lacks, or of everything where that is not opened again.
            None => {
                let kept = self.record.to_open(&id);
                let seen = kept.map_or_else(Seen::default, |kept| kept.standing.seen.clone());
                (id, seen, called)
            }
        };
        if !self.may_read(screen, &id)? {
            return Ok(());
        }
        match self.hand_over_to(&id, &seen, &[], false) {
            Some(hand_over) => {
                screen.shown(&format!("{} would be sent:", printable(&title)), &hand_over)
            }
            None => screen.aside(&format!("({} has missed nothing)", printable(&title))),
        }
    }
}

/// [`cut_to`] for an agent. ⚠ Where all of it is, the end of a hand-over says:
/// the chat's record is nothing it is told of.
fn cut(text: &str, limit: usize) -> String {
    cut_to(text, limit, " […cut]")
}

/// `text`, an agent's, with each of its lines marked as said by one: ⚠ a line
/// could be made to read as what the developer said, or the hand-over.
fn quote(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(|line| format!("> {line}")).collect();
    lines.join("\n")
}

/// How much of a message is told.
enum Shape {
    Whole,
    /// Its weightiest lines, and how many more there are.
    Short(String, usize),
    /// Passages reserved when even the usual summary might not fit.
    Excerpt(String, usize),
    /// How it begins, where there is no room for more.
    Beginning,
    /// Not even that.
    Out,
}

impl Shape {
    /// Whether restoring a developer message in full could recover a correction.
    fn cut_words(&self, entry: &Entry) -> bool {
        let Entry::Developer { text, .. } = entry else {
            return false;
        };
        matches!(self, Self::Short(..) | Self::Beginning)
            && text.chars().nth(WHOLE).is_none()
            && loses_words(text)
    }

    /// An upgrade can spend the space already charged to its quotation.
    /// Each new entry pays for its label once.
    fn room(&self, left: usize) -> Option<usize> {
        match self {
            Self::Out => left.checked_sub(LABEL),
            Self::Beginning => Some(left + BEGINNING),
            Self::Excerpt(text, _) => Some(left + text.chars().count()),
            _ => None,
        }
    }
}

/// What a message told in short lacks: where no line is gone, one was cut.
fn left_out(lines: usize) -> String {
    match lines {
        0 => "long lines cut".to_owned(),
        _ => format!("{} left out", changes::some(lines, "line")),
    }
}

/// Choose from the visible, missed entries only. Keep the latest answer,
/// developer messages and Telmoni updates ahead of older agent quotations.
fn shapes(entries: &[(usize, &Entry)], budget: usize) -> Vec<Shape> {
    let answers = |entry: &Entry| matches!(entry, Entry::Agent { silent: false, .. });
    let last = entries.iter().rposition(|(_, entry)| answers(entry));
    let of = |wanted: fn(&Entry) -> bool| {
        let all = entries.iter().enumerate().rev();
        all.filter(move |(_, (_, entry))| wanted(entry))
            .map(|(at, _)| at)
    };
    let said = of(|entry| matches!(entry, Entry::Developer { .. }));
    let told = of(|entry| matches!(entry, Entry::Told(_)));
    let answers = of(|entry| matches!(entry, Entry::Agent { .. }));
    let first = last.into_iter().chain(said.clone()).chain(told);
    let earlier = answers.filter(|at| Some(*at) != last);
    let mut shapes: Vec<Shape> = entries.iter().map(|_| Shape::Out).collect();
    let mut left = fill(entries, first.clone(), &mut shapes, budget);
    fill(entries, earlier.clone(), &mut shapes, left);
    // Preserve the ordinary hand-over whenever all the answers fit.
    let lost = |shapes: &[Shape], at: usize| {
        matches!(shapes[at], Shape::Beginning | Shape::Out)
            && matches!(entries[at].1, Entry::Agent { silent: false, .. })
    };
    if earlier.clone().any(|at| lost(&shapes, at)) {
        // At most a fifth of the history, leaving the rest for recent work.
        let most = budget / 5;
        let settles = |at: usize| matches!(entries[at].1, Entry::Agent { text, silent: false, .. } if !strongest(text).is_empty());
        // ⚠ The developer's own long messages can fill the gap alone. The
        // oldest are told in short, which keeps what they settle, before an
        // older answer's decision is the one to go.
        if left < most && earlier.clone().any(|at| lost(&shapes, at) && settles(at)) {
            for at in said.clone().rev() {
                // A later correction may have been cut or skipped entirely.
                // Give it the same priority as on the first pass.
                if let Some(freed) = spare(entries[at].1, &mut shapes[at]) {
                    left = fill(entries, first.clone(), &mut shapes, left + freed);
                    if left >= most && !said.clone().any(|i| shapes[i].cut_words(entries[i].1)) {
                        break;
                    }
                }
            }
        }
        let allowance = left.min(most);
        let used = reserve(entries, earlier.clone(), &mut shapes, allowance);
        fill(entries, earlier, &mut shapes, left - used);
    }
    shapes
}

/// The space a long developer message can give up without losing a correction.
fn spare(entry: &Entry, shape: &mut Shape) -> Option<usize> {
    let (Shape::Whole, Entry::Developer { text, .. }) = (&*shape, entry) else {
        return None;
    };
    let whole = text.chars().count();
    if whole <= LINE || loses_words(text) {
        return None;
    }
    let (short, out) = shortened(text)?;
    let freed = whole - short.chars().count();
    *shape = Shape::Short(short, out);
    Some(freed)
}

/// One passage per answer before a second or third. More decisive wording
/// comes first, then the later answer. Only keep indexes until a passage fits.
fn reserve(
    entries: &[(usize, &Entry)],
    earlier: impl Iterator<Item = usize>,
    shapes: &mut [Shape],
    allowance: usize,
) -> usize {
    let mut choices = Vec::new();
    for at in earlier {
        shapes[at] = Shape::Out;
        if let Entry::Agent {
            text,
            silent: false,
            ..
        } = entries[at].1
        {
            let best = strongest(text);
            if !best.is_empty() {
                choices.push((at, text, best));
            }
        }
    }
    let mut left = allowance;
    for rank in 0..PASSAGES {
        choices.retain(|(at, _, best)| {
            best.len() > rank && (rank == 0 || matches!(shapes[*at], Shape::Excerpt(..)))
        });
        choices.sort_unstable_by_key(|(at, _, best)| (best[rank].0, *at));
        for &(at, text, ref best) in choices.iter().rev() {
            let Some(room) = shapes[at].room(left) else {
                break;
            };
            let (shape, cost) = match excerpt(text, &best[..=rank]) {
                Some((short, out)) => {
                    let cost = short.chars().count();
                    (Shape::Excerpt(short, out), cost)
                }
                None => (Shape::Whole, text.chars().count()),
            };
            if cost <= room {
                shapes[at] = shape;
                left = room - cost;
            }
        }
    }
    allowance - left
}

fn fill(
    entries: &[(usize, &Entry)],
    order: impl Iterator<Item = usize>,
    shapes: &mut [Shape],
    mut left: usize,
) -> usize {
    for at in order {
        // Keep the summaries made by spare. An earlier pass may also have
        // shortened a message whose correction fell beyond the cut.
        let room = match &shapes[at] {
            shape @ Shape::Short(short, _) if shape.cut_words(entries[at].1) => {
                Some(left + short.chars().count())
            }
            shape => shape.room(left),
        };
        let Some(room) = room else {
            continue;
        };
        let (text, whole) = match entries[at].1 {
            Entry::Told(told) => (None, told.line.chars().count().min(LINE)),
            Entry::Developer { text, .. } | Entry::Agent { text, .. } => {
                (Some(text), text.chars().count())
            }
        };
        let (shape, takes) = if whole <= WHOLE.min(room) {
            (Shape::Whole, whole)
        } else {
            let short = text.and_then(|text| shortened(text));
            let short = short.map(|(short, out)| (short.chars().count(), short, out));
            match short.filter(|(long, _, _)| *long <= room) {
                Some((long, short, out)) => (Shape::Short(short, out), long),
                None if matches!(shapes[at], Shape::Out) && text.is_some() && room >= BEGINNING => {
                    (Shape::Beginning, BEGINNING)
                }
                None => continue,
            }
        };
        shapes[at] = shape;
        left = room - takes;
    }
    left
}

struct Listed {
    at: usize,
    back: bool,
    tell: bool,
}

/// Puts `change`, a file and who changed it, in `files` once, with where it
/// came among them and whether all they did to it was put `back`. ⚠ It is
/// looked up, not held against each of the others: a turn can change
/// thousands of files.
fn list<T: Ord>(files: &mut BTreeMap<T, Listed>, change: T, back: bool, tell: bool) {
    let at = files.len();
    let file = files.entry(change).or_insert(Listed { at, back, tell });
    file.back &= back;
    file.tell |= tell;
}

/// `files` in the order they were listed, each with whether it was put back.
fn in_order<T>(files: BTreeMap<T, Listed>) -> Vec<(T, bool)> {
    let mut files: Vec<_> = files.into_iter().filter(|(_, item)| item.tell).collect();
    files.sort_by_key(|(_, item)| item.at);
    let files = files.into_iter().map(|(file, item)| (file, item.back));
    files.collect()
}

/// What is said of a change that was put `back`.
fn since(back: bool) -> &'static str {
    if back { "; put back since" } else { "" }
}

/// The first of `files` as a hand-over lists them under `heading`, each in
/// the line `told` gives, and once; and how many more there are. Nothing
/// where there are none.
fn some_of<T: Ord>(heading: &str, files: &[T], told: impl Fn(&T) -> String) -> String {
    let mut known = BTreeSet::new();
    let once: Vec<&T> = files.iter().filter(|file| known.insert(*file)).collect();
    if once.is_empty() {
        return String::new();
    }
    let mut lines = vec![heading.to_owned()];
    for file in once.iter().take(BRIEFED) {
        let line = told(file);
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    if once.len() > BRIEFED {
        lines.push(format!("(and {} more)", once.len() - BRIEFED));
    }
    format!("\n{}\n", lines.join("\n"))
}

/// What is said of a message that kept `note`, which no longer stands, or
/// said it `again` though it did not: and of the one that took its place where
/// that may be named.
pub(super) fn no_longer_stands(note: &Note, by: Option<&Note>, again: bool) -> String {
    let how = by.map(|by| format!(": {} took its place", by.id));
    let (one, id, how) = (note.one(), note.id, how.unwrap_or_default());
    match again {
        false => format!("(⚠ Its {one} {id} no longer stands{how}.)"),
        true => format!("(⚠ It says {one} {id} again, which no longer stands{how}.)"),
    }
}

/// What a hand-over says of the `left` that it does not tell, each `one` of
/// them, behind `indent`: nothing where it tells all.
fn in_the_copy(left: usize, one: &str, indent: &str) -> String {
    match left {
        0 => String::new(),
        1 => format!("{indent}(1 {one} is in the copy of the chat)\n"),
        left => format!("{indent}({left} {one}s are in the copy of the chat)\n"),
    }
}

/// A file that a message changed.
pub(super) struct Changed {
    /// Its path in the checkout, or as it was named where it is outside.
    path: PathBuf,
    /// Whether its agent reported the change.
    said: bool,
    /// How it changed in ways its agent did not report, where it did.
    unsaid: Option<How>,
}

impl Changed {
    /// The file in a line, as the person is shown it.
    pub(super) fn told(&self) -> String {
        match (self.said, self.unsaid) {
            (_, None) => changes::shown(&self.path),
            (true, Some(_)) => {
                format!("{} (also in ways not reported)", changes::shown(&self.path))
            }
            (false, Some(how)) => format!("{} (not reported)", changes::told(how, &self.path)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// A list says each thing once, and how many it leaves out.
    #[test]
    fn a_long_list_is_cut_short_and_says_so() {
        let rows = |many: usize| -> Vec<String> { (0..many).map(|n| format!("- {n}")).collect() };
        let listed = |rows: &[String]| some_of("Files:", rows, String::clone);
        assert_eq!(listed(&[]), "");
        let twice = [rows(BRIEFED), rows(BRIEFED)].concat();
        let whole = listed(&twice);
        assert_eq!(whole, format!("\nFiles:\n{}\n", rows(BRIEFED).join("\n")));
        assert_eq!(listed(&rows(BRIEFED + 2)), format!("{whole}(and 2 more)\n"));
        // Files told alike are told in one line, and no more are asked about
        // than are listed.
        let asked = std::cell::Cell::new(0);
        let alike = some_of("Files:", &rows(BRIEFED + 2), |row| {
            asked.set(asked.get() + 1);
            match row.len() {
                3 => "- one".to_owned(),
                _ => "- two".to_owned(),
            }
        });
        assert_eq!(alike, "\nFiles:\n- one\n- two\n(and 2 more)\n");
        assert_eq!(asked.get(), BRIEFED);
    }

    thread_local! {
        /// How often one file was held against another, in this test.
        static COMPARED: Cell<usize> = const { Cell::new(0) };
    }

    /// A file that counts each time it is held against another.
    struct Counted(usize);

    impl PartialEq for Counted {
        fn eq(&self, other: &Self) -> bool {
            COMPARED.set(COMPARED.get() + 1);
            self.0 == other.0
        }
    }

    impl Eq for Counted {}

    impl PartialOrd for Counted {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }

    impl Ord for Counted {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            COMPARED.set(COMPARED.get() + 1);
            self.0.cmp(&other.0)
        }
    }

    /// Comparing every changed file with all the others used to stall the
    /// chat for seconds. Limit each file to a few hundred comparisons.
    #[test]
    fn thousands_of_files_are_listed_without_holding_each_against_all() {
        let many = 5_000;
        let mut files = Default::default();
        for turn in 0..2 {
            for file in 0..many {
                list(&mut files, Counted(file), turn == 0, true);
            }
        }
        let files: Vec<(Counted, bool)> = (0..many).map(|file| (Counted(file), false)).collect();
        let listed = some_of("Files:", &files, |(file, _)| format!("- {}", file.0));
        assert!(listed.ends_with(&format!("(and {} more)\n", many - BRIEFED)));
        assert!(COMPARED.get() < 500 * many, "{}", COMPARED.get());
    }

    /// ⚠ All that is told takes room, a short message under its number and a
    /// line on the files too: what there is none for is not told, the earliest
    /// first, but for the last answer.
    #[test]
    fn what_is_told_takes_no_more_than_there_is_room_for() {
        let developer = |text: &str| Entry::Developer {
            to: "Fake".to_owned(),
            text: text.to_owned(),
        };
        let agent = |text: &str| Entry::Agent {
            by: "Fake".to_owned(),
            text: text.to_owned(),
            silent: false,
            files: Vec::new(),
            unsaid: Vec::new(),
        };
        let line = |text: String| {
            Entry::Told(super::super::record::Told {
                line: text,
                names: BTreeSet::new(),
                unnamed: String::new(),
                asked: None,
                late: false,
                note: true,
            })
        };
        let told = |entries: &[Entry], budget: usize| -> String {
            let numbered: Vec<(usize, &Entry)> = (1..).zip(entries).collect();
            let shape = |shape: &Shape| match shape {
                Shape::Whole => 'w',
                Shape::Short(..) => 's',
                Shape::Excerpt(..) => 'e',
                Shape::Beginning => 'b',
                Shape::Out => '.',
            };
            shapes(&numbered, budget).iter().map(shape).collect()
        };
        let short: Vec<Entry> = (0..6).map(|_| developer("0123456789")).collect();
        // Each takes its line as well as what it says.
        assert_eq!(told(&short, 3 * (LABEL + 10)), "...www");
        assert_eq!(told(&short, 3 * (LABEL + 10) - 1), "....ww");
        assert_eq!(told(&short, 0), "......");
        let mixed = [
            agent("0123456789"),
            developer("0123456789"),
            line("0123456789".to_owned()),
            agent("0123456789"),
        ];
        // The last answer, then what the person said, then the files.
        for (room, shown) in [(1, "...w"), (2, ".w.w"), (3, ".www"), (4, "wwww")] {
            assert_eq!(told(&mixed, room * (LABEL + 10)), shown);
        }
        // No line on the files takes more than is told of it.
        let long = [line("a".repeat(2 * LINE)), developer("0123456789")];
        assert_eq!(told(&long, 2 * LABEL + LINE + 10), "ww");
        // An answer there is no room for is told by how it begins.
        let answer = [agent(&"a".repeat(WHOLE + 1))];
        assert_eq!(told(&answer, LABEL + BEGINNING), "b");
        assert_eq!(told(&answer, LABEL + BEGINNING - 1), ".");
        // Reserving a line of an older answer must not crowd out a later
        // correction, even one the developer never labelled as a note.
        let older = format!(
            "{}\nWe decided on CSV.\n{}",
            "x".repeat(300),
            "y".repeat(300)
        );
        let priority = [
            agent(&older),
            developer("Use JSON instead."),
            line("The developer unpinned #2".to_owned()),
            agent(&"x".repeat(400)),
        ];
        assert_eq!(told(&priority, 600), ".www");
        assert_eq!(told(&priority, 800), "ewww");
        let small = "We agreed.\nx\nWe decided.";
        let fits = [agent(small), agent(&"x".repeat(400))];
        assert_eq!(told(&fits, 2 * LABEL + 400 + small.len()), "ww");
    }

    /// The developer's own long messages used to leave an older answer no
    /// room at all. The oldest is told in short, and no more of them than
    /// the decision needs.
    #[test]
    fn a_long_gap_of_the_developers_messages_leaves_room_for_an_older_decision() {
        let developer = |text: String| Entry::Developer {
            to: "Fake".to_owned(),
            text,
        };
        let agent = |text: String| Entry::Agent {
            by: "Fake".to_owned(),
            text,
            silent: false,
            files: Vec::new(),
            unsaid: Vec::new(),
        };
        let pasted = |mark: &str| format!("{mark}\nUse JSON instead.\n{}\nend", "x".repeat(13_000));
        let edge = "y".repeat(9_000);
        let entries = [
            agent(format!("{edge}\nWe decided on CSV.\n{edge}")),
            developer(pasted("one")),
            developer(pasted("two")),
            developer(pasted("three")),
            agent("ok".to_owned()),
        ];
        let numbered: Vec<_> = (1..).zip(&entries).collect();
        let chosen = shapes(&numbered, BUDGET);
        let [
            Shape::Short(decision, _),
            Shape::Short(first, _),
            Shape::Whole,
            Shape::Whole,
            Shape::Whole,
        ] = chosen.as_slice()
        else {
            let told: Vec<_> = chosen
                .iter()
                .map(|shape| match shape {
                    Shape::Whole => "whole",
                    Shape::Short(..) => "short",
                    Shape::Excerpt(..) => "excerpt",
                    Shape::Beginning => "beginning",
                    Shape::Out => "out",
                })
                .collect();
            panic!("expected only the oldest of the developer's messages in short: {told:?}");
        };
        assert!(decision.contains("\nWe decided on CSV.\n"), "{decision}");
        // What the developer corrected there is kept.
        assert!(first.contains("Use JSON instead."), "{first}");
        // ⚠ One whose correction would be cut off stays whole. The next
        // makes the room.
        let late = format!("{} Use JSON instead.", "x ".repeat(6_500));
        let entries = [
            agent(format!("{edge}\nWe decided on CSV.\n{edge}")),
            developer(late),
            developer(pasted("two")),
            developer(pasted("three")),
            agent("ok".to_owned()),
        ];
        let numbered: Vec<_> = (1..).zip(&entries).collect();
        assert!(matches!(
            shapes(&numbered, BUDGET).as_slice(),
            [
                Shape::Short(..),
                Shape::Whole,
                Shape::Short(..),
                Shape::Whole,
                Shape::Whole
            ]
        ));
        // Without an older decision to make room for, all of them stay whole.
        let entries = [
            agent(format!("{edge}\nIt parses the rows.\n{edge}")),
            developer(pasted("one")),
            developer(pasted("two")),
            developer(pasted("three")),
            agent("ok".to_owned()),
        ];
        let numbered: Vec<_> = (1..).zip(&entries).collect();
        let chosen = shapes(&numbered, BUDGET);
        assert!(matches!(
            chosen.as_slice(),
            [
                Shape::Out | Shape::Beginning,
                Shape::Whole,
                Shape::Whole,
                Shape::Whole,
                Shape::Whole
            ]
        ));
    }

    #[test]
    fn a_long_gap_gives_each_answer_a_chance_before_taking_more_lines() {
        let strong = "We agreed on α because it is fast.";
        let earlier = "We chose β.";
        let later = "We chose γ.";
        let another = "We chose δ.";
        let agent = |text: String| Entry::Agent {
            by: "Fake".to_owned(),
            text,
            silent: false,
            files: Vec::new(),
            unsaid: Vec::new(),
        };
        let edge = "x".repeat(300);
        let old = |text: &str| agent(format!("{edge}\n{text}\n{edge}"));
        // Only two passages fit. Count characters, including each newline
        // and one label per answer, even when adding a second passage.
        let spare = 2 * LABEL + strong.chars().count() + later.chars().count() + 2;
        let entries = [
            old(&format!("{strong}\n{another}")),
            old(earlier),
            old(later),
            agent("x".repeat(800)),
        ];
        let numbered: Vec<_> = (1..).zip(&entries).collect();
        for extra in [0, another.chars().count() + 1] {
            let chosen = shapes(&numbered, LABEL + 800 + spare + extra);
            let [
                Shape::Excerpt(first, _),
                Shape::Out,
                Shape::Excerpt(third, _),
                Shape::Whole,
            ] = chosen.as_slice()
            else {
                panic!("expected the strongest and the later of two equally weighted answers");
            };
            assert_eq!(third, &format!("{later}\n"));
            assert!(first.starts_with(strong));
            assert_eq!(first.contains(another), extra > 0);
            assert_eq!(
                first.chars().count() + third.chars().count() + 2 * LABEL,
                spare + extra
            );
        }
    }

    /// Files are listed in the order they first came, whatever their names,
    /// and one is put back only where all that was done to it is.
    #[test]
    fn files_keep_their_order_and_are_back_only_where_all_of_it_is() {
        let mut files = BTreeMap::new();
        for (file, back) in [
            ("b", true),
            ("a", true),
            ("b", false),
            ("c", false),
            ("a", true),
        ] {
            list(&mut files, file, back, true);
        }
        assert_eq!(in_order(files), [("b", false), ("a", true), ("c", false)]);
    }
}
