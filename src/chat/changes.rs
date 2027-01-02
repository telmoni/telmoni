//! What is said of the files here: what changed in them outside a turn, and
//! what `/changes` shows of the last one.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use serde_json::{Value, json};

use super::Chat;
use super::diff::diff;
use super::files::{Begun, Last, Step, all_saved, inside, unseen};
use super::output::Output;
use super::record::{Entry, Told, asked, with};
use crate::acp::event::FileChange;
use crate::snapshots::{Change, Held, How, Notes, Store};
use crate::text::{cut_to, on_one_line, printable};

/// The most of a file that is read to show how it changed, in bytes.
const SHOWN: u64 = 1 << 20;

/// The most files a line names.
const NAMED: usize = 20;

/// The most files a list shows that nothing is asked about.
const LISTED: usize = 200;

impl Chat<'_> {
    /// A snapshot of the files as they are now: none where none can be
    /// taken, which `missed` says.
    pub(super) fn snapshot(&mut self, screen: &mut Output<'_, '_>) -> Result<Option<String>> {
        let files = &mut self.files;
        files.taken = None;
        files.open();
        let Some(store) = &files.store else {
            return Ok(None);
        };
        let mut said = Ok(());
        let taken = store.take(&mut || {
            said = screen.hint("(taking a first snapshot of the files here)\n");
        });
        let taken = match taken {
            Ok((tree, notes)) => {
                files.missed = None;
                files.taken = Some((tree.clone(), notes));
                Some(tree)
            }
            Err(why) => {
                files.miss(&why, false);
                None
            }
        };
        said.map(|()| taken)
    }

    /// Says why no snapshot was taken, once for each reason.
    pub(super) fn missed(&mut self, screen: &mut Output<'_, '_>) -> Result<()> {
        if let Some((why, said)) = &mut self.files.missed
            && !*said
        {
            *said = true;
            screen.note(&format!(
                "(no snapshot of the files here could be taken: {why})"
            ))?;
        }
        Ok(())
    }

    /// Snapshots the files, nothing going, and tells what changed in them
    /// since they were last seen: outside a turn, or with nothing to say
    /// how. None where no snapshot can be taken.
    pub(super) fn look(&mut self, screen: &mut Output<'_, '_>) -> Result<Option<String>> {
        let Some(now) = self.snapshot(screen)? else {
            return Ok(None);
        };
        let begun = self.files.begun.clone();
        if let Some(begun) = begun.filter(|begun| begun.before.is_none()) {
            // Nor was it seen before it began: nothing shows what it changed.
            let by = self.title_of(&begun.to);
            self.files.latest = Some(begun.over(&by, None));
            self.files.begun = None;
        }
        let row = json!({ "snapshot": now });
        if let Some((begun, how)) = self.files.unclosed()
            && let Some(before) = begun.before.clone()
        {
            let by = self.title_of(&begun.to);
            let row = with(row, "unfinished", Some(&by));
            let row = with(row, "notes", self.files.noted(Some(&now)));
            if before == now {
                self.files.heed(&row);
                self.record.write(&row);
                return Ok(Some(now));
            }
            let changes = self.since(&before, &now);
            let older = changes.as_ref().map(|all| self.files.older(&begun, all));
            let row = with(row, "older", older.and_then(|older| all_saved(&older)));
            let row = with(row, "asked", self.record.asked_in(begun.turn));
            let changed = self.listed(changes, self.files.notes_on(&before), &now);
            let name = begun.name(&by);
            let line = format!("{name} {how}; since it began, by it or outside it: ");
            self.tell(screen, line, changed, row)?;
            return Ok(Some(now));
        }
        let (Last::Quiet(seen) | Last::Blind(seen)) = &self.files.last else {
            self.files.last = Last::Quiet(now.clone());
            return Ok(Some(now));
        };
        if *seen == now {
            self.files.last = Last::Quiet(now.clone());
            return Ok(Some(now));
        }
        let changed = self.listed(self.since(seen, &now), self.files.notes_on(seen), &now);
        let line = match &self.files.last {
            Last::Blind(_) => {
                "Files here changed in an agent's turn or outside one, with no snapshot of them \
                 taken then to say which: "
            }
            _ => OUTSIDE,
        };
        let row = with(row, "notes", self.files.noted(Some(&now)));
        self.tell(screen, line.to_owned(), changed, row)?;
        Ok(Some(now))
    }

    /// Says what the files tell of the `review` by `title` that just ended, by
    /// the snapshots before and `after` it, each none where it was not taken:
    /// that some changed, and which of them nothing says the source of. ⚠ Its own
    /// agent is told those too, whose findings may be of what they held before.
    pub(super) fn reviewed(
        &mut self,
        screen: &mut Output<'_, '_>,
        title: &str,
        review: &Begun,
        after: Option<&str>,
    ) -> Result<()> {
        // That it began unseen was said before it was sent.
        let Some(before) = &review.before else {
            return Ok(());
        };
        let Some(after) = after else {
            let why = self.files.why();
            return screen.note(&format!(
                "(⚠ nothing here tells whether files changed while {title} reviewed them: {why})"
            ));
        };
        if before == after {
            return Ok(());
        }
        let edited = self.files.latest.as_ref().map(|step| step.edited.clone());
        let edited = edited.unwrap_or_default();
        let how = if edited.is_empty() {
            format!("files here changed while {title} reviewed them")
        } else {
            format!(
                "{title} says it changed files here in its review, which its provider mode was to \
                 prevent"
            )
        };
        screen.note(&format!(
            "(⚠ {how}. Check the findings against the current files.)"
        ))?;
        let mut changes = self.since(before, after);
        if let Some(changes) = &mut changes {
            changes.retain(|change| !edited.contains(&change.path));
            if changes.is_empty() {
                return Ok(());
            }
        }
        // ⚠ Its end has put its own notes in the place of the last there were.
        let noted = self.files.notes(review.notes.as_ref());
        let changed = self.listed(changes, noted, after);
        let row = json!({ "snapshot": after });
        let row = with(row, "notes", self.files.noted(Some(after)));
        let line = "Files changed during review, source unknown: ".to_owned();
        self.tell(screen, line, changed, row)
    }

    /// The files that differ from the snapshot `from` to the one `now` just
    /// taken: none where that cannot be read.
    fn since(&self, from: &str, now: &str) -> Option<Vec<Change>> {
        self.files.store.as_ref()?.changes(from, now).ok()
    }

    /// Says `line`, something that happened to the files or was made of
    /// them, with the `names` that end it, and keeps it as `row` in the
    /// record, where each agent is told it with what it missed.
    pub(super) fn tell(
        &mut self,
        screen: &mut Output<'_, '_>,
        line: String,
        names: Names,
        row: Value,
    ) -> Result<()> {
        let told = Told {
            unnamed: format!("{line}{UNNAMED}"),
            line: line + &names.said,
            names: names.files.into_iter().collect(),
            asked: asked(&row),
            late: false,
            note: false,
        };
        let mut row = with(row, "told", Some(&told.line));
        if !told.names.is_empty() {
            row = with(row, "names", all_saved(&told.names));
            row = with(row, "unnamed", Some(&told.unnamed));
        }
        self.files.heed(&row);
        let line = format!("({})", told.line);
        // Kept first: what was done is known even where it cannot be shown.
        self.record.push(Entry::Told(told), row);
        screen.note(&line)
    }

    /// The name of the agent `id`, as the chat knows it.
    pub(super) fn title_of(&self, id: &str) -> String {
        let started = self.seats.iter().find(|seat| seat.id == id);
        let added = || self.place.agents.iter().find(|(added, _)| added == id);
        started
            .map(|seat| seat.title.clone())
            .or_else(|| added().map(|(_, name)| printable(name)))
            .unwrap_or_else(|| printable(id))
    }

    /// The files that differ from an earlier snapshot, `before` being the notes on
    /// that, to `now`, the one just taken, by the `changes` between them, in a
    /// line.
    fn listed(&self, changes: Option<Vec<Change>>, before: Option<Notes>, now: &str) -> Names {
        let read = changes.and_then(|changes| {
            let unsure = self.unsure(before, None, now, &changes)?;
            Some(named(&changes, &unsure))
        });
        read.unwrap_or_else(|| Names {
            said: "which ones could not be read".to_owned(),
            files: Vec::new(),
        })
    }

    /// What tells which of `changes` nothing says is one: by the notes on
    /// the snapshot `before` them, those on the one `after`, and what is there
    /// `now`, when the last one was just taken.
    pub(super) fn unsure(
        &self,
        before: Option<Notes>,
        after: Option<Notes>,
        now: &str,
        changes: &[Change],
    ) -> Option<Unsure> {
        let paths = changes.iter().map(|change| change.path.as_path());
        let still = self.files.store.as_ref()?.unkept(now, paths).ok()?;
        Some(Unsure {
            before,
            after,
            still,
        })
    }

    /// The same for what changed in `step`.
    fn unsure_in(&self, step: &Step, now: &str, changes: &[Change]) -> Option<Unsure> {
        let (before, after) = &step.notes;
        let notes = |name: &Option<String>| self.files.notes(name.as_ref());
        self.unsure(notes(before), notes(after), now, changes)
    }

    /// The files the agent of `step` said it changed that no snapshot
    /// shows, in a line: those outside this folder, and those here that
    /// none covers.
    pub(super) fn uncovered(&self, step: &Step) -> Option<String> {
        let (before, after) = step.sides.as_ref()?;
        if step.said.is_empty() {
            return None;
        }
        let store = self.files.store.as_ref()?;
        let before = store.entries(before).ok()?;
        let after = store.entries(after).ok()?;
        let mut names: Vec<String> = Vec::new();
        for said in &step.said {
            let held = |path: &Path| before.contains_key(path) || after.contains_key(path);
            let name = printable(said);
            if unseen(&self.files.cwd, said, held) && !names.contains(&name) {
                names.push(name);
            }
        }
        (!names.is_empty()).then(|| {
            format!(
                "{} also said it changed these, which no snapshot covers, so they are \
                 neither shown nor put back: {}",
                step.by,
                most(&names)
            )
        })
    }

    /// What the last turn changed, when it changed files, in a line for the
    /// person.
    pub(super) fn last_changed(&self) -> Option<String> {
        let step = self.files.latest.as_ref()?;
        let (before, after) = step.changed()?;
        let mut changes = self.files.store.as_ref()?.changes(before, after).ok()?;
        let unsure = self.unsure_in(step, after, &changes)?;
        let said = |change: &Change| step.edited.contains(&change.path);
        changes.retain(|change| said(change) || !step.review && unsure.why(change).is_none());
        let unsaid = changes.iter().filter(|change| !said(change)).count();
        let (files, them) = match changes.len() {
            0 => return None,
            1 => ("1 file".to_owned(), "it"),
            n => (format!("{n} files"), "them"),
        };
        Some(if unsaid == 0 {
            format!("(this turn changed {files}; /changes shows {them} and /undo puts {them} back)")
        } else if unsaid == changes.len() {
            format!(
                "({files} changed in this turn in ways {} did not report; /changes shows \
                 {them}, and /undo all asks before putting {them} back)",
                step.by
            )
        } else {
            format!(
                "({files} changed in this turn, {unsaid} of them in ways {} did not report; \
                 /changes shows them, /undo puts back the others)",
                step.by
            )
        })
    }

    /// What `/changes`, `/undo` and `/redo` say where there is no snapshot.
    pub(super) fn no_snapshot(&mut self, screen: &mut Output<'_, '_>) -> Result<()> {
        let why = self.files.why();
        screen.aside(&format!("(no snapshot of the files here: {why})"))
    }

    /// Shows what the last turn changed in the files, and what has changed
    /// since; or how, for the file `rest` names.
    pub(super) fn changes(&mut self, screen: &mut Output<'_, '_>, rest: &str) -> Result<()> {
        let Some(now) = self.look(screen)? else {
            return self.no_snapshot(screen);
        };
        let Some(step) = self.files.latest.clone() else {
            return screen.aside("(no turn in this chat has ended yet)");
        };
        let Some((before, after)) = &step.sides else {
            return screen.aside(&format!(
                "(no snapshot was taken on both sides of {}: nothing shows what it changed)",
                step.name()
            ));
        };
        let Some(store) = self.files.store.as_ref() else {
            return self.no_snapshot(screen);
        };
        if !rest.is_empty() {
            let Some(path) = inside(&self.files.cwd, Path::new(rest)) else {
                return screen.aside(&format!(
                    "(`{}` is no file in this folder)",
                    printable(rest)
                ));
            };
            let trees = [before.as_str(), after.as_str(), now.as_str()];
            let lines = match self.drawn_in(store, &path, &step, trees, screen.live.is_some()) {
                Ok(lines) => lines,
                Err(why) => return unread(screen, &why),
            };
            if lines.is_empty() {
                return match unchanged(store, &self.files.cwd, &path, trees, &step.name()) {
                    Ok(line) => screen.aside(&line),
                    Err(why) => unread(screen, &why),
                };
            }
            for (heading, change) in lines {
                if let Some(live) = screen.live {
                    live.change(heading, change);
                } else {
                    let mut list = vec![(heading, false)];
                    list.extend(change.into_iter().map(|line| (line, false)));
                    screen.listed(&list)?;
                }
            }
            return Ok(());
        }
        let read = store.changes(before, after).and_then(|turn| {
            let since = store.changes(after, &now)?;
            Ok((turn, since))
        });
        let (turn, since) = match read {
            Ok(read) => read,
            Err(why) => return unread(screen, &why),
        };
        let unsure = self.unsure_in(&step, &now, &turn);
        let unsure = unsure.unwrap_or_default();
        // One that only came into view, or left it, is not said to have changed.
        let (unknown, changed): (Vec<Change>, Vec<Change>) =
            turn.iter().cloned().partition(|change| {
                !step.edited.contains(&change.path) && unsure.why(change).is_some()
            });
        let mut lines = Vec::new();
        if let Some(how) = step.unfinished {
            let name = step.name();
            lines.push(match changed.len() {
                0 => (format!("{name} {how}, and changed no file here."), false),
                n => {
                    let files = some(n, "file");
                    let since = "since it began, by it or outside it";
                    (format!("{name} {how}; {since}, {files} changed:"), false)
                }
            });
            lines.extend(rows(&changed, &unsure));
        } else {
            let (edited, others): (Vec<Change>, Vec<Change>) = changed
                .into_iter()
                .partition(|change| step.edited.contains(&change.path));
            let (name, files) = (step.name(), some(edited.len(), "file"));
            let ran = if !edited.is_empty() {
                lines.push((format!("{name} changed {files}:"), false));
                "it"
            } else if others.is_empty() {
                lines.push((format!("{name} changed no file here."), false));
                "it"
            } else {
                &name
            };
            // What it reported and was found to have made is no guess.
            let known = Unsure {
                still: unsure.still.clone(),
                ..Unsure::default()
            };
            lines.extend(rows(&edited, &known));
            if !others.is_empty() {
                let files = some(others.len(), "file");
                lines.push((
                    format!(
                        "While {ran} ran, {files} changed in ways {} did not report ({ANYONE}):",
                        step.by
                    ),
                    false,
                ));
                lines.extend(rows(&others, &unsure));
            }
        }
        if !unknown.is_empty() {
            lines.push(("Nothing says whether these changed too:".to_owned(), false));
            lines.extend(rows(&unknown, &unsure));
        }
        if !since.is_empty() {
            let after = self.files.notes(step.notes.1.as_ref());
            let unsure = self.unsure(after, None, &now, &since);
            lines.push(("Since then:".to_owned(), false));
            lines.extend(rows(&since, &unsure.unwrap_or_default()));
        }
        lines.extend(self.uncovered(&step).map(|line| (line, false)));
        let unsaid = turn
            .iter()
            .any(|change| !step.edited.contains(&change.path));
        let more = match (turn.is_empty(), self.files.steps.is_empty()) {
            (true, true) => "",
            (true, false) => "/undo is about the last turn that did change files.",
            (false, _) if step.review && unsaid => {
                "/changes <file> shows how one changed; /undo puts back only what an agent \
                 reported: nothing says who changed the rest during a review."
            }
            (false, _) if unsaid => {
                "/changes <file> shows how one changed; /undo puts back what an agent reported, \
                 and /undo all asks about the rest too."
            }
            (false, _) => {
                "/changes <file> shows how one changed; /undo puts the turn's files back."
            }
        };
        if !more.is_empty() {
            lines.push((more.to_owned(), false));
        }
        screen.listed(&lines)
    }

    /// How the file `path` changed in `step` and since, by the snapshots
    /// before it, after it and just taken, as lines under a heading for each:
    /// none when it differs between none of those.
    fn drawn_in(
        &self,
        store: &Store,
        path: &Path,
        step: &Step,
        [before, after, now]: [&str; 3],
        whole: bool,
    ) -> Result<Vec<(String, Vec<String>)>> {
        let notes = |name: &Option<String>| self.files.notes(name.as_ref());
        let known = step.edited.contains(path);
        let mut lines = Vec::new();
        for (heading, from, to, noted) in [
            (
                step.within(),
                before,
                after,
                (
                    notes(&step.notes.0).filter(|_| !known),
                    notes(&step.notes.1),
                ),
            ),
            (
                "Since then:".to_owned(),
                after,
                now,
                (notes(&step.notes.1), None),
            ),
        ] {
            let mut changes = store.changes(from, to)?;
            changes.retain(|change| change.path == path);
            let Some(change) = changes.first() else {
                continue;
            };
            let unsure = self.unsure(noted.0, noted.1, now, &changes);
            let drawn = drawn(store, change, &unsure.unwrap_or_default(), whole);
            lines.push((heading, drawn));
        }
        Ok(lines)
    }
}

/// Who else may have changed a file while an agent worked.
pub(super) const ANYONE: &str = "a command it ran, you, or another program may have changed them";

/// What tells of files that changed outside any turn: ⚠ a program may be one
/// that an agent left running.
pub(super) const OUTSIDE: &str = "Files here changed outside this chat's turns, by the \
                                  developer, another chat or a program: ";

/// What an agent is told in place of names, one of them not being for it.
const UNNAMED: &str = "not named here, since one of them is private or Git ignores it";

/// Files as a line names them at its end.
pub(super) struct Names {
    pub(super) said: String,
    pub(super) files: Vec<PathBuf>,
}

impl Names {
    /// Each of `files` as it is said, its path with it, and how many more
    /// there are than a line names.
    pub(super) fn new(files: Vec<(String, PathBuf)>) -> Self {
        let (names, mut files): (Vec<String>, Vec<PathBuf>) = files.into_iter().unzip();
        files.truncate(NAMED);
        Self {
            said: most(&names),
            files,
        }
    }
}

/// Says that the snapshots something is told from could not be read.
pub(super) fn unread(screen: &mut Output<'_, '_>, why: &anyhow::Error) -> Result<()> {
    screen.aside(&format!(
        "(the snapshots for that could not be read: {})",
        printable(&format!("{why:#}"))
    ))
}

/// What the person asked, in a line short enough to name a turn by.
pub(super) fn quoted(asked: &str) -> String {
    let line = printable(asked.lines().next().unwrap_or_default());
    format!("\"{}\"", cut_to(&line, 60, "…"))
}

/// `count` of `what`, in words.
pub(crate) fn some(count: usize, what: &str) -> String {
    match count {
        1 => format!("1 {what}"),
        _ => format!("{count} {what}s"),
    }
}

/// A path as a line shows it, all of it: ⚠ a person is asked about files by
/// their names, and two may differ in what does not show, or is no text.
pub(super) fn shown(path: &Path) -> String {
    let chunks = path.as_os_str().as_encoded_bytes().utf8_chunks();
    let written = chunks.map(|chunk| {
        let odd = chunk.invalid().iter().map(|byte| format!("\\x{byte:02x}"));
        [on_one_line(chunk.valid())]
            .into_iter()
            .chain(odd)
            .collect::<String>()
    });
    written.collect()
}

/// What tells a file that came or went between two snapshots from one that
/// only one of them covers, the rules for that having changed.
#[derive(Default)]
pub(super) struct Unsure {
    /// The notes on the snapshot before, and after.
    before: Option<Notes>,
    after: Option<Notes>,
    /// The files that are there now, though the last snapshot lacks them.
    still: BTreeSet<PathBuf>,
}

impl Unsure {
    /// Why nothing says that `change` was one, where nothing does.
    fn why(&self, change: &Change) -> Option<&'static str> {
        let passed = |notes: &Option<Notes>| {
            let notes = notes.as_ref();
            notes.is_some_and(|notes| notes.passed(&change.path))
        };
        match change.how() {
            How::Deleted if self.still.contains(&change.path) => {
                Some("still there: no snapshot covers it now")
            }
            How::Deleted if passed(&self.after) => Some("no snapshot covered it after that"),
            How::Added if passed(&self.before) => Some("no snapshot covered it before that"),
            _ => None,
        }
    }
}

fn how(how: How) -> &'static str {
    match how {
        How::Added => "added",
        How::Changed => "changed",
        How::Deleted => "deleted",
    }
}

/// At most `NAMED` of `names` in a line, saying how many more there are.
pub(super) fn most(names: &[String]) -> String {
    let mut line = names
        .iter()
        .take(NAMED)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > NAMED {
        line.push_str(&format!(", and {} more", names.len() - NAMED));
    }
    line
}

/// How a file changed, and its name on one line.
pub(super) fn told(change: How, path: &Path) -> String {
    format!("{} {}", how(change), shown(path))
}

/// `changes` in a line: how each file changed, and its path. Those that are
/// `unsure` are ⚠ counted alone: each agent is told the line, and none is to
/// know what Git ignores.
pub(super) fn named(changes: &[Change], unsure: &Unsure) -> Names {
    let (other, sure): (Vec<&Change>, Vec<&Change>) = changes
        .iter()
        .partition(|change| unsure.why(change).is_some());
    let sure = sure
        .into_iter()
        .map(|change| (told(change.how(), &change.path), change.path.clone()));
    let sure = Names::new(sure.collect());
    let names = Some(sure.said).filter(|names| !names.is_empty());
    let (came, left): (Vec<&Change>, Vec<&Change>) = other
        .into_iter()
        .partition(|change| change.how() == How::Added);
    let count = |files: Vec<&Change>, how: &str| {
        (!files.is_empty()).then(|| format!("{} {how}", some(files.len(), "file")))
    };
    let parts = [
        names,
        count(came, "that no snapshot covered before"),
        count(left, "still there that no snapshot covers now"),
    ];
    Names {
        said: parts.into_iter().flatten().collect::<Vec<_>>().join(", "),
        files: sure.files,
    }
}

/// `changes` as the lines of a list: how each file changed, its path, and
/// the lines that came and left where it is text; or why that is `unsure`.
fn rows(changes: &[Change], unsure: &Unsure) -> Vec<(String, bool)> {
    let mut rows: Vec<(String, bool)> = changes
        .iter()
        .take(LISTED)
        .map(|change| {
            if let Some(why) = unsure.why(change) {
                let row = format!("  unknown  {}  ({why})", shown(&change.path));
                return (row, false);
            }
            let lines = match (change.how(), change.lines) {
                _ if change.link() == Some(true) => "(now a link)".to_owned(),
                _ if change.link() == Some(false) => "(a link no more)".to_owned(),
                (How::Changed, _) if change.mode_alone() => "(its permissions)".to_owned(),
                (_, None) => "(not text)".to_owned(),
                (How::Added, Some((0, _))) | (How::Deleted, Some((_, 0))) => "(empty)".to_owned(),
                (How::Added, Some((came, _))) => format!("+{came}"),
                (How::Deleted, Some((_, left))) => format!("-{left}"),
                (How::Changed, Some((came, left))) => format!("+{came} -{left}"),
            };
            let row = format!(
                "  {:<7}  {}  {lines}",
                how(change.how()),
                shown(&change.path)
            );
            (row, false)
        })
        .collect();
    if changes.len() > LISTED {
        rows.push((format!("  and {} more", changes.len() - LISTED), false));
    }
    rows
}

/// What is said of the file `path`, which differs between none of the
/// snapshots `trees`, those of `turn` and the one just taken: that it did
/// not change, or why nothing says whether it did.
fn unchanged(
    store: &Store,
    cwd: &Path,
    path: &Path,
    trees: [&str; 3],
    turn: &str,
) -> Result<String> {
    let mut held = false;
    for tree in trees {
        held |= store.entries(tree)?.contains_key(path);
    }
    let name = shown(path);
    Ok(match cwd.join(path).symlink_metadata() {
        // Who may read it is not in a snapshot's files.
        _ if held => format!("(what `{name}` holds did not change in {turn} or since)"),
        Ok(found) if found.is_dir() => format!("(`{name}` is a folder: name a file in it)"),
        // Nothing is known of a file that no snapshot holds.
        Ok(_) => format!("(no snapshot covers `{name}`: nothing shows whether it changed)"),
        Err(_) => format!("(`{name}` is no file here, and no snapshot holds one)"),
    })
}

/// How the file of `change` differs between the two snapshots that is of, as
/// lines; or why nothing says that it does, where that is `unsure`.
fn drawn(store: &Store, change: &Change, unsure: &Unsure, whole: bool) -> Vec<String> {
    let name = shown(&change.path);
    let mut blobs = store.blobs();
    let mut side = |held: &Option<Held>| -> Result<String> {
        let mut text = Vec::new();
        if let Some((_, id)) = held {
            blobs.copy(id, SHOWN, &mut text)?;
        }
        Ok(String::from_utf8_lossy(&text).into_owned())
    };
    let why = unsure.why(change);
    let sides = if let Some(why) = why {
        Err(anyhow!(why))
    } else if change.lines.is_none() && !change.mode_alone() {
        Err(anyhow!("it is not text"))
    } else {
        side(&change.was).and_then(|old| Ok((old, side(&change.is)?)))
    };
    let mut drawn = match sides {
        Ok((old, new)) => diff(
            &FileChange {
                path: Some(name.to_owned()),
                old_text: Some(old),
                new_text: Some(new),
                ..FileChange::default()
            },
            whole,
        ),
        Err(why) => vec![
            format!("± {name}"),
            format!("  ({})", printable(&format!("{why:#}"))),
        ],
    };
    if why.is_some() {
        return drawn;
    }
    match (&change.was, &change.is) {
        _ if change.link() == Some(true) => drawn.push("  (it is a link now)".to_owned()),
        _ if change.link() == Some(false) => drawn.push("  (it is a link no more)".to_owned()),
        (Some((was, _)), Some((is, _))) if was != is => {
            drawn.push("  (its permissions changed)".to_owned());
        }
        (None, _) if change.lines == Some((0, 0)) => drawn.push("  (a new file, empty)".to_owned()),
        (_, None) if change.lines == Some((0, 0)) => {
            drawn.push("  (an empty file, deleted)".to_owned());
        }
        _ => {}
    }
    drawn
}
