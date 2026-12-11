//! What a chat's turns did to the files in its folder, from a snapshot
//! taken either side of each: shown, and put back when the person says so.
//! ⚠ No file is put back unasked, and the files are snapshotted first, so
//! what was put back can be taken back.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::snapshots::{Change, How, Store};
use super::{Asked, Chat, Entry, Pending, Screen, diff, lines};
use crate::acp::{copied, text};
use crate::transport::{clipped, printable, printable_error};

/// The most of a file that is read to show how it changed, in bytes.
pub(super) const SHOWN: u64 = 1 << 20;

/// The most files a line names.
const NAMED: usize = 20;

/// The most files a list shows.
pub(super) const LISTED: usize = 200;

/// The most of a change that an agent is told line by line, in bytes.
const TOLD: u64 = 12_000;

/// The lines either side of one that are shown with it.
const AROUND: usize = 2;

/// A turn that changed files, or a run's work kept in them, by the
/// snapshots either side of it.
#[derive(Clone)]
struct Step {
    /// The agent that worked in it, with its model when it said.
    by: String,
    /// What the person asked of it.
    asked: String,
    before: String,
    after: String,
    /// Whether it never ended: `after` is from when the chat next looked.
    unfinished: bool,
    /// The files its agent said it changed.
    said: Vec<String>,
    /// The run whose work was kept, by its number, when it was no turn.
    run: Option<usize>,
}

impl Step {
    /// Whose turn or run it was and what was asked, as a line names it.
    fn name(&self) -> String {
        match self.run {
            Some(run) => run_named(&self.by, run, &self.asked),
            None => format!("{}'s turn ({})", self.by, quoted(&self.asked)),
        }
    }
}

/// A step whose files were put back, by the snapshots either side of that.
struct Undone {
    step: Step,
    was: String,
    now: String,
}

/// A turn begun and not ended.
#[derive(Clone)]
struct Begun {
    /// The agent it went to, by its id.
    to: String,
    asked: String,
    before: String,
}

/// Files to put back, as the person was shown them.
pub(super) struct Plan {
    /// Whether it takes a putting back back.
    redo: bool,
    /// The turn it is of, by the snapshot before it.
    of: String,
    /// The snapshot the files are put back from.
    target: String,
    paths: Vec<PathBuf>,
    /// The snapshot the person was shown them against.
    shown: String,
}

/// Where a chat's files were last seen, by the snapshot of them then.
#[derive(Debug, Default, PartialEq, Eq)]
enum Last {
    #[default]
    Never,
    /// With nothing going: what differs since was changed outside a turn.
    Quiet(String),
    /// Before a turn began or ended, or files were put back, with no
    /// snapshot taken: nothing says what changed what differs since.
    Blind(String),
}

/// A chat's snapshots of the files in its folder, and what they say of its
/// turns.
#[derive(Default)]
pub(super) struct Files {
    /// Where its store is kept, and what Git needs of the environment to
    /// honour the person's ignore rules; none takes no snapshot.
    kept: Option<(PathBuf, Vec<(&'static str, OsString)>)>,
    cwd: PathBuf,
    /// The store, once a snapshot has been taken.
    store: Option<Store>,
    /// Why the last snapshot wanted was not taken, and whether that was said.
    missed: Option<(String, bool)>,
    last: Last,
    begun: Option<Begun>,
    /// The turns whose files can be put back, the last one first.
    steps: Vec<Step>,
    /// The ones put back, the last one the first to be taken back.
    undone: Vec<Undone>,
}

impl Files {
    /// These, their snapshots kept as `kept` says for a chat held in `cwd`.
    pub(super) fn kept_in(
        mut self,
        kept: Option<(PathBuf, Vec<(&'static str, OsString)>)>,
        cwd: &Path,
    ) -> Self {
        self.kept = kept;
        cwd.clone_into(&mut self.cwd);
        self
    }

    /// What the lines of a reopened chat's record say of its files.
    pub(super) fn replay(rows: &[Value]) -> Self {
        let mut files = Self::default();
        for row in rows {
            files.heed(row);
        }
        files
    }

    /// Takes in a line of the chat's record, as it is written or read
    /// again: what it says of the files moves on what can be put back.
    /// Whether it ended a turn that changed files.
    pub(super) fn heed(&mut self, row: &Value) -> bool {
        let snapshot = text(row, "snapshot").map(str::to_owned);
        let mut changed = false;
        if let Some(by) = text(row, "by") {
            let begun = self.begun.take();
            if by == "developer" {
                self.begun = snapshot.clone().map(|before| Begun {
                    to: text(row, "to").unwrap_or_default().to_owned(),
                    asked: text(row, "text").unwrap_or_default().to_owned(),
                    before,
                });
            } else if let (Some(begun), Some(after)) = (begun, snapshot.clone()) {
                let said = row.get("files").and_then(Value::as_array);
                let said = said.into_iter().flatten().filter_map(Value::as_str);
                changed = self.turned(Step {
                    by: text(row, "signed").unwrap_or(by).to_owned(),
                    asked: begun.asked,
                    before: begun.before,
                    after,
                    unfinished: false,
                    said: said.map(str::to_owned).collect(),
                    run: None,
                });
            }
        } else if let Some(by) = text(row, "unfinished") {
            if let (Some(begun), Some(after)) = (self.begun.take(), snapshot.clone()) {
                self.turned(Step {
                    by: by.to_owned(),
                    asked: begun.asked,
                    before: begun.before,
                    after,
                    unfinished: true,
                    said: Vec::new(),
                    run: None,
                });
            }
        } else if let Some(run) = row.get("keep").and_then(Value::as_u64) {
            // A run's work put in the files can be put back as a turn's can.
            if let (Some(was), Some(after)) = (text(row, "was"), snapshot.clone()) {
                self.turned(Step {
                    by: text(row, "signed").unwrap_or_default().to_owned(),
                    asked: text(row, "asked").unwrap_or_default().to_owned(),
                    before: was.to_owned(),
                    after,
                    unfinished: false,
                    said: Vec::new(),
                    run: usize::try_from(run).ok(),
                });
            }
        } else if let Some(of) = text(row, "undo") {
            match (self.steps.pop(), text(row, "was"), snapshot.clone()) {
                (Some(step), Some(was), Some(now)) if step.before == of => {
                    self.undone.push(Undone {
                        step,
                        was: was.to_owned(),
                        now,
                    });
                }
                // Put back with no snapshot after: it cannot be taken back.
                (Some(step), ..) if step.before == of => {}
                // The record does not follow: nothing before here is put back.
                _ => self.forget(),
            }
        } else if let Some(of) = text(row, "redo") {
            match self.undone.pop() {
                Some(undone) if undone.step.before == of => self.steps.push(undone.step),
                _ => self.forget(),
            }
        } else if row.get("told").is_none() || snapshot.is_none() {
            return false;
        }
        let ended = text(row, "by").is_some_and(|by| by != "developer");
        self.last = match (snapshot, std::mem::take(&mut self.last)) {
            // Begun unseen, a turn's end says nothing unless the files are as last seen.
            (Some(now), Last::Blind(seen)) if ended && now != seen => Last::Blind(seen),
            (Some(now), _) => Last::Quiet(now),
            (None, Last::Quiet(seen) | Last::Blind(seen)) => Last::Blind(seen),
            (None, Last::Never) => Last::Never,
        };
        changed
    }

    /// Keeps `step` as one that can be put back, if it changed a file:
    /// whether it did. What was put back before it can no longer be taken
    /// back, the files having moved on.
    fn turned(&mut self, step: Step) -> bool {
        let changed = step.before != step.after;
        if changed {
            self.steps.push(step);
            self.undone.clear();
        }
        changed
    }

    fn forget(&mut self) {
        self.steps.clear();
        self.undone.clear();
    }

    /// Whether the files have been seen: a chat reopened then says what
    /// changed in them since.
    pub(super) fn seen(&self) -> bool {
        self.last != Last::Never
    }

    /// The snapshot taken before the turn going began: none when no turn
    /// is going, or none was taken then.
    pub(super) fn begun_before(&self) -> Option<&str> {
        self.begun.as_ref().map(|begun| begun.before.as_str())
    }

    /// The snapshot the files were just seen at with nothing going: none
    /// when the last one wanted was not taken.
    pub(super) fn quiet(&self) -> Option<&str> {
        match &self.last {
            Last::Quiet(seen) if self.missed.is_none() => Some(seen),
            _ => None,
        }
    }

    /// Keeps why no snapshot was taken, `said` or yet to be: a reason met
    /// again while it lasts is not said again.
    fn miss(&mut self, why: &anyhow::Error, said: bool) {
        let why = printable_error(why);
        if self.missed.as_ref().is_none_or(|(known, _)| *known != why) {
            self.missed = Some((why, said));
        }
    }

    /// Why there is no snapshot to go by, for a line that says so: said
    /// there, it is not said again.
    pub(super) fn why(&mut self) -> String {
        let Some((why, said)) = &mut self.missed else {
            return "this chat keeps none".to_owned();
        };
        *said = true;
        why.clone()
    }
}

impl Chat<'_> {
    /// A snapshot of the files as they are now: none where none can be
    /// taken, which `missed` says.
    pub(super) fn snapshot(&mut self, screen: &mut Screen<'_, '_>) -> Result<Option<String>> {
        let files = &mut self.files;
        let Some((dir, environment)) = &files.kept else {
            return Ok(None);
        };
        if files.store.is_none() {
            // Tried each time: a folder can become a working tree.
            match Store::open(dir, &files.cwd, environment) {
                Ok(store) => files.store = Some(store),
                Err(why) => {
                    // Where the files were never seen, why is said when asked.
                    let said = !files.seen();
                    files.miss(&why, said);
                }
            }
        }
        let Some(store) = &files.store else {
            return Ok(None);
        };
        let mut said = Ok(());
        let taken = store.take(&mut || {
            said = screen.hint("(taking a first snapshot of the files here)\n");
        });
        said?;
        match taken {
            Ok(tree) => {
                files.missed = None;
                Ok(Some(tree))
            }
            Err(why) => {
                files.miss(&why, false);
                Ok(None)
            }
        }
    }

    /// Says how what was just put in the files is taken back: by `back`,
    /// or not at all when no snapshot was taken after (`now`).
    pub(super) fn after(
        &mut self,
        screen: &mut Screen<'_, '_>,
        now: Option<&str>,
        back: Option<&str>,
    ) -> Result<()> {
        match (now, back) {
            (None, _) => {
                self.missed(screen)?;
                screen.aside("(no snapshot could be taken after: this cannot be taken back)")
            }
            (Some(_), Some(back)) => screen.aside(&format!(
                "({back} takes that back; each agent is told when it is next sent a message)"
            )),
            (Some(_), None) => screen.aside("(each agent is told when it is next sent a message)"),
        }
    }

    /// Says why no snapshot was taken, once for each reason.
    pub(super) fn missed(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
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
    pub(super) fn look(&mut self, screen: &mut Screen<'_, '_>) -> Result<Option<String>> {
        let Some(now) = self.snapshot(screen)? else {
            return Ok(None);
        };
        if let Some(begun) = self.files.begun.clone() {
            // The chat ended in the middle of this turn.
            let by = self.title_of(&begun.to);
            let row = json!({ "unfinished": by, "snapshot": now });
            if begun.before == now {
                self.files.heed(&row);
                self.record.write(row);
            } else {
                let line = format!(
                    "{by}'s turn ({}) never finished; since it began, by it or outside it: {}",
                    quoted(&begun.asked),
                    self.listed(&begun.before, &now)
                );
                self.tell(screen, line, row)?;
            }
        } else {
            let line = match &self.files.last {
                Last::Quiet(seen) if *seen != now => Some(format!(
                    "Files here changed outside any agent's turn, by the developer or a \
                     program of theirs: {}",
                    self.listed(seen, &now)
                )),
                Last::Blind(seen) if *seen != now => Some(format!(
                    "Files here changed in an agent's turn or outside one, with no snapshot \
                     of them taken then to say which: {}",
                    self.listed(seen, &now)
                )),
                _ => None,
            };
            match line {
                Some(line) => self.tell(screen, line, json!({ "snapshot": now }))?,
                None => self.files.last = Last::Quiet(now.clone()),
            }
        }
        Ok(Some(now))
    }

    /// Says `line`, something that happened to the files or was made of
    /// them, and keeps it as `row` in the record, where each agent is told
    /// it with what it missed.
    pub(super) fn tell(
        &mut self,
        screen: &mut Screen<'_, '_>,
        line: String,
        row: Value,
    ) -> Result<()> {
        let row = with(row, "told", Some(&line));
        self.files.heed(&row);
        screen.note(&format!("({line})"))?;
        self.record.push(Entry::Told(line), row);
        Ok(())
    }

    /// The name of the agent `id`, as the chat knows it.
    fn title_of(&self, id: &str) -> String {
        let started = self.seats.iter().find(|seat| seat.id == id);
        let added = || self.place.agents.iter().find(|(added, _)| added == id);
        started
            .map(|seat| seat.title.clone())
            .or_else(|| added().map(|(_, name)| printable(name)))
            .unwrap_or_else(|| printable(id))
    }

    /// The files that differ from the snapshot `from` to `now`, the one
    /// just taken, in a line.
    fn listed(&self, from: &str, now: &str) -> String {
        let read = self.files.store.as_ref().map(|store| {
            let changes = store.changes(from, now)?;
            let unkept = store.unkept(now, paths(&changes))?;
            anyhow::Ok(named(&changes, &unkept))
        });
        match read {
            Some(Ok(line)) => line,
            _ => "which ones could not be read".to_owned(),
        }
    }

    /// The file `name` names, from the chat's folder: none when it is not
    /// inside it.
    pub(super) fn inside(&self, name: &str) -> Option<PathBuf> {
        inside(&self.files.cwd, name)
    }

    /// The files the agent of `step` said it changed that no snapshot
    /// shows, in a line: those outside this folder, and those here that
    /// none covers.
    fn uncovered(&self, step: &Step) -> Option<String> {
        if step.said.is_empty() {
            return None;
        }
        let store = self.files.store.as_ref()?;
        let before = store.entries(&step.before).ok()?;
        let after = store.entries(&step.after).ok()?;
        let mut names: Vec<String> = Vec::new();
        for said in &step.said {
            let unseen = match self.inside(said) {
                None => true,
                Some(path) => {
                    !before.contains_key(&path)
                        && !after.contains_key(&path)
                        && self.files.cwd.join(&path).symlink_metadata().is_ok()
                }
            };
            let name = printable(said);
            if unseen && !names.contains(&name) {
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

    /// What the last turn that changed files changed, in a line for the
    /// person.
    pub(super) fn last_changed(&self) -> Option<String> {
        let step = self.files.steps.last()?;
        let changes = self
            .files
            .store
            .as_ref()?
            .changes(&step.before, &step.after);
        let n = changes.ok()?.len();
        let (files, them) = (some(n, "file"), if n == 1 { "it" } else { "them" });
        Some(format!(
            "(this turn changed {files}; /changes shows {them} and /undo puts {them} back)"
        ))
    }

    /// The store, where a snapshot has been taken.
    pub(super) fn store(&self) -> Result<&Store> {
        let store = self.files.store.as_ref();
        store.context("this chat has no snapshot of the files")
    }

    /// Opens the store where it has not been: a chat reopened opens it
    /// once something in it is read, though no snapshot is taken.
    pub(super) fn opened(&mut self) -> Result<()> {
        let files = &mut self.files;
        if files.store.is_none()
            && let Some((dir, environment)) = &files.kept
        {
            files.store = Some(Store::open(dir, &files.cwd, environment)?);
        }
        Ok(())
    }

    /// What the turns that changed files and were not undone changed, as
    /// the files differ at the snapshot `now` from before the first of
    /// those turns: that snapshot, and each file. None when no turn has.
    pub(super) fn so_far(&self, now: &str) -> Result<Option<(String, Vec<Change>)>> {
        let Some(first) = self.files.steps.first() else {
            return Ok(None);
        };
        let store = self.store()?;
        let mut theirs = BTreeSet::new();
        for step in &self.files.steps {
            let changed = store.changes(&step.before, &step.after)?;
            theirs.extend(changed.into_iter().map(|change| change.path));
        }
        // A file changed only outside a turn is no part of what the turns did.
        let mut changes = store.changes(&first.before, now)?;
        changes.retain(|change| theirs.contains(&change.path));
        Ok(Some((first.before.clone(), changes)))
    }

    /// The files that differ from the snapshot `from` to `to`.
    pub(super) fn between(&self, from: &str, to: &str) -> Result<Vec<Change>> {
        self.store()?.changes(from, to)
    }

    /// `changes`, from the snapshot `from` to `to`, as an agent is told
    /// them: a line for each file, then how each changed as Git writes it,
    /// as far as `TOLD` goes.
    pub(super) fn change_told(
        &self,
        (from, to): (&str, &str),
        changes: &[Change],
    ) -> Result<String> {
        told_of(self.store()?, (from, to), changes)
    }

    /// The lines around line `at` of the file `name` names, numbered, as
    /// the snapshot `tree` has them: none where it holds no such line.
    pub(super) fn lines_at(&self, tree: &str, name: &str, at: usize) -> Option<Vec<String>> {
        let path = self.inside(name)?;
        lines_at(self.files.store.as_ref()?, tree, &path, at)
    }

    /// What `/changes`, `/undo` and `/redo` say where there is no snapshot.
    pub(super) fn no_snapshot(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let why = self.files.why();
        screen.aside(&format!("(no snapshot of the files here: {why})"))
    }

    /// Shows what the last turn that changed files changed in them, and
    /// what has changed since; or how, for the file `rest` names.
    pub(super) fn changes(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        let Some(now) = self.look(screen)? else {
            return self.no_snapshot(screen);
        };
        let Some(step) = self.files.steps.last().cloned() else {
            return screen
                .aside("(no turn in this chat has changed a file that a snapshot covers)");
        };
        let Some(store) = self.files.store.as_ref() else {
            return self.no_snapshot(screen);
        };
        if !rest.is_empty() {
            let Some(path) = self.inside(rest) else {
                return screen.aside(&format!(
                    "(`{}` is no file in this folder)",
                    printable(rest)
                ));
            };
            let lines = match drawn_in(store, &path, &step, &now) {
                Ok(lines) => lines,
                Err(why) => return unread(screen, &why),
            };
            if lines.is_empty() {
                let trees = [step.before.as_str(), step.after.as_str(), now.as_str()];
                return match unchanged(store, &self.files.cwd, &path, trees, &step.name()) {
                    Ok(line) => screen.aside(&line),
                    Err(why) => unread(screen, &why),
                };
            }
            return screen.listed(&lines);
        }
        let read = store.changes(&step.before, &step.after).and_then(|turn| {
            let since = store.changes(&step.after, &now)?;
            let unkept = store.unkept(&now, paths(&turn).chain(paths(&since)))?;
            Ok((turn, since, unkept))
        });
        let (turn, since, unkept) = match read {
            Ok(read) => read,
            Err(why) => return unread(screen, &why),
        };
        let files = some(turn.len(), "file");
        let heading = if step.unfinished {
            format!(
                "{} never finished; since it began, by it or outside it, {files} changed:",
                step.name()
            )
        } else if step.run.is_some() {
            format!("Keeping {} changed {files}:", step.name())
        } else {
            format!("{} changed {files}:", step.name())
        };
        let mut lines = vec![(heading, false)];
        lines.extend(rows(&turn, &unkept));
        if !since.is_empty() {
            lines.push(("Since then:".to_owned(), false));
            lines.extend(rows(&since, &unkept));
        }
        lines.extend(self.uncovered(&step).map(|line| (line, false)));
        let whose = match step.run {
            Some(_) => "those",
            None => "the turn's",
        };
        let more = format!("/changes <file> shows how one changed; /undo puts {whose} files back.");
        lines.push((more, false));
        screen.listed(&lines)
    }

    /// Shows the files the last turn that changed any would be put back
    /// in, each as it was before that turn, and asks whether to.
    pub(super) fn undo(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let Some(now) = self.look(screen)? else {
            return self.no_snapshot(screen);
        };
        let Some(step) = self.files.steps.last().cloned() else {
            return screen.aside("(no turn in this chat has changed a file to put back)");
        };
        let heading = if step.unfinished {
            format!(
                "To put back what changed since {} began, by it or outside it:",
                step.name()
            )
        } else {
            format!("To put back what {} changed:", step.name())
        };
        let plan = Plan {
            redo: false,
            of: step.before.clone(),
            target: step.before.clone(),
            paths: Vec::new(),
            shown: now,
        };
        let also = self.uncovered(&step);
        self.offer(screen, (heading, "Put {} back"), plan, &step.after, also)
    }

    /// Shows the files the last putting back would be taken back in, and
    /// asks whether to.
    pub(super) fn redo(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let Some(now) = self.look(screen)? else {
            return self.no_snapshot(screen);
        };
        let Some(undone) = self.files.undone.last() else {
            return screen.aside("(no /undo to take back)");
        };
        let heading = format!("To take back the undo of {}:", undone.step.name());
        let plan = Plan {
            redo: true,
            of: undone.step.before.clone(),
            target: undone.was.clone(),
            paths: Vec::new(),
            shown: now,
        };
        let left = undone.now.clone();
        self.offer(screen, (heading, "Take that back in {}"), plan, &left, None)
    }

    /// Shows under `heading` each file that putting back as `plan` says
    /// would change, the files having been left as the snapshot `left` has
    /// them, and asks `question` of those files for a yes.
    fn offer(
        &mut self,
        screen: &mut Screen<'_, '_>,
        (heading, question): (String, &str),
        mut plan: Plan,
        left: &str,
        also: Option<String>,
    ) -> Result<()> {
        let Some(store) = self.files.store.as_ref() else {
            return self.no_snapshot(screen);
        };
        let read = store.changes(&plan.target, left).and_then(|back| {
            let since = store.changes(left, &plan.shown)?;
            let refused = store.refused(&plan.shown, paths(&back))?;
            Ok((back, since, refused))
        });
        let (back, since, refused) = match read {
            Ok(read) => read,
            Err(why) => return unread(screen, &why),
        };
        let since: BTreeSet<&Path> = paths(&since).collect();
        let mut lines = vec![(heading, false)];
        for change in back.iter().take(LISTED) {
            let what = match (refused.get(&change.path), change.how) {
                (Some(why), _) => format!("stays as it is: {}", printable(why)),
                (None, How::Added) => "is deleted".to_owned(),
                (None, How::Deleted) => "comes back".to_owned(),
                (None, How::Changed) => "goes back to how it was".to_owned(),
            };
            let mut line = format!("  {}  {what}", shown(&change.path));
            if since.contains(change.path.as_path()) && !refused.contains_key(&change.path) {
                line.push_str("  (changed again since: that goes too)");
            }
            lines.push((line, false));
        }
        lines.extend(more(back.len(), LISTED));
        lines.extend(also.map(|line| (line, false)));
        screen.listed(&lines)?;
        plan.paths = unrefused(back, &refused);
        let Some(these) = these_files(plan.paths.len()) else {
            return screen.aside("(no file would change: nothing to put back)");
        };
        screen.aside(&format!(
            "? {}? yes does; no leaves every file as it is",
            question.replace("{}", &these)
        ))?;
        self.pending = Some(Pending::now(Asked::PutBack(plan)));
        Ok(())
    }

    /// Puts the files of `plan` back, the person having said yes, if they
    /// are still as they were shown. ⚠ They are snapshotted first, so this
    /// can be taken back, and each agent is told with what it missed.
    pub(super) fn put_back(&mut self, screen: &mut Screen<'_, '_>, plan: Plan) -> Result<()> {
        let Some(was) = self.look(screen)? else {
            let why = self.files.why();
            return screen.note(&format!(
                "(nothing was put back: no snapshot of the files could be taken first: {why})"
            ));
        };
        let top = if plan.redo {
            self.files.undone.last().map(|undone| &undone.step)
        } else {
            self.files.steps.last()
        };
        let step = top.filter(|step| step.before == plan.of).cloned();
        let (Some(step), Some(store), true) = (step, self.files.store.as_ref(), was == plan.shown)
        else {
            return screen.note(
                "(nothing was put back: the files changed after you were shown what would be)",
            );
        };
        let left = match store.put_back(&plan.target, &was, &plan.paths) {
            Ok(left) => left,
            Err(why) => {
                return screen.note(&format!(
                    "(nothing was put back: {})",
                    printable_error(&why)
                ));
            }
        };
        let now = self.snapshot(screen)?;
        let (back, not) = sorted(&plan.paths, &left);
        if back.is_empty() {
            return screen.note(&format!("(no file was put back: {})", most(&not)));
        }
        let files = some(back.len(), "file");
        let mut line = if plan.redo {
            format!(
                "The developer took back the undo of {}, leaving {files} as before that undo: {}",
                step.name(),
                most(&back)
            )
        } else {
            format!(
                "The developer undid {} in the files, putting {files} back as before it: {}",
                step.name(),
                most(&back)
            )
        };
        if !not.is_empty() {
            line.push_str(&format!("; not put back: {}", most(&not)));
        }
        let key = if plan.redo { "redo" } else { "undo" };
        let row = with(
            json!({ key: plan.of, "was": was }),
            "snapshot",
            now.as_deref(),
        );
        self.tell(screen, line, row)?;
        let back = (!plan.redo).then_some("/redo");
        self.after(screen, now.as_deref(), back)
    }
}

impl Step {
    /// What heads how one file changed in it.
    fn within(&self) -> String {
        if self.unfinished {
            format!(
                "Since {} began, which never finished, by it or outside it:",
                self.name()
            )
        } else {
            format!("In {}:", self.name())
        }
    }
}

/// The file `name` names, from the folder `cwd`: none when it is not
/// inside it. One a reviewer names in its copy of the folder is that
/// folder's.
pub(super) fn inside(cwd: &Path, name: &str) -> Option<PathBuf> {
    let whole = cwd.canonicalize().ok();
    let path = Path::new(name);
    let path = path
        .strip_prefix(cwd)
        .ok()
        .or_else(|| path.strip_prefix(whole.as_deref()?).ok())
        .or_else(|| copied(path))
        .unwrap_or(path);
    let mut inside = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(part) => inside.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!inside.as_os_str().is_empty()).then_some(inside)
}

/// `changes`, from the snapshot `from` to `to` in `store`, as an agent is
/// told them: a line for each file, then how each changed as Git writes it,
/// as far as `TOLD` goes.
pub(super) fn told_of(
    store: &Store,
    (from, to): (&str, &str),
    changes: &[Change],
) -> Result<String> {
    let unkept = store.unkept(to, paths(changes))?;
    let mut told = String::new();
    for (row, _) in rows(changes, &unkept) {
        told.push_str(&row);
        told.push('\n');
    }
    // One still there that a snapshot lacks was not deleted: no patch says so.
    let known = changes.iter().take(LISTED);
    let known: Vec<&Path> = known
        .filter(|change| !stayed(change, &unkept))
        .map(|change| change.path.as_path())
        .collect();
    let (patch, whole) = store.patch((from, to), &known, TOLD)?;
    told.push_str(&lines(&patch));
    if !whole || changes.len() > LISTED {
        told.push_str("(how the rest changed is not told here: read the files)\n");
    }
    Ok(told)
}

/// The lines around line `at` of the file `path`, numbered, as the snapshot
/// `tree` in `store` has them: none where it holds no such line.
pub(super) fn lines_at(store: &Store, tree: &str, path: &Path, at: usize) -> Option<Vec<String>> {
    let text = String::from_utf8(store.read(tree, path, SHOWN).ok()??).ok()?;
    around(&text, at)
}

/// `row` with `key` set to `value`, when there is one.
pub(super) fn with(mut row: Value, key: &str, value: Option<&str>) -> Value {
    if let (Some(fields), Some(value)) = (row.as_object_mut(), value) {
        fields.insert(key.to_owned(), json!(value));
    }
    row
}

/// The lines around line `at` of `text`, numbered: none where it has no
/// such line, as where an agent named one that is no line of any file.
fn around(text: &str, at: usize) -> Option<Vec<String>> {
    let from = at.checked_sub(1)?.saturating_sub(AROUND);
    if at > text.lines().count() {
        return None;
    }
    let around = text.lines().enumerate().skip(from).take(at + AROUND - from);
    Some(
        around
            .map(|(index, line)| format!("{:>4}  {}", index + 1, lines(line)))
            .collect(),
    )
}

/// Says that the snapshots something is told from could not be read.
pub(super) fn unread(screen: &mut Screen<'_, '_>, why: &anyhow::Error) -> Result<()> {
    screen.aside(&format!(
        "(the snapshots for that could not be read: {})",
        printable_error(why)
    ))
}

/// The run `id` by `by`, asked `task`, as a line names it.
pub(super) fn run_named(by: &str, id: usize, task: &str) -> String {
    format!("{by}'s run #{id} ({})", quoted(task))
}

/// What the person asked, in a line short enough to name a turn by.
fn quoted(asked: &str) -> String {
    let line = super::board::first_line(asked);
    format!("\"{}\"", clipped(&line))
}

/// `count` of `what`, in words.
pub(crate) fn some(count: usize, what: &str) -> String {
    match count {
        1 => format!("1 {what}"),
        _ => format!("{count} {what}s"),
    }
}

/// A path as a line shows it.
pub(super) fn shown(path: &Path) -> String {
    printable(&path.to_string_lossy())
}

/// The paths of `changes`.
pub(super) fn paths(changes: &[Change]) -> impl Iterator<Item = &Path> {
    changes.iter().map(|change| change.path.as_path())
}

/// The files of `paths` that were put in place, and those `left` as they
/// were, with why, as a line names them.
pub(super) fn sorted(paths: &[PathBuf], left: &[(PathBuf, String)]) -> (Vec<String>, Vec<String>) {
    let done = paths
        .iter()
        .filter(|path| !left.iter().any(|(not, _)| not == *path))
        .map(|path| shown(path))
        .collect();
    let not = left
        .iter()
        .map(|(path, why)| format!("{} ({})", shown(path), printable(why)))
        .collect();
    (done, not)
}

/// The paths of `changes` that putting them in the files would change.
pub(super) fn unrefused(changes: Vec<Change>, refused: &BTreeMap<PathBuf, String>) -> Vec<PathBuf> {
    changes
        .into_iter()
        .map(|change| change.path)
        .filter(|path| !refused.contains_key(path))
        .collect()
}

/// How a question names `count` files: none for none.
pub(super) fn these_files(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("this file".to_owned()),
        n => Some(format!("these {n} files")),
    }
}

/// The row ending a list that shows `shown` of `total`, when some are left out.
pub(super) fn more(total: usize, shown: usize) -> Option<(String, bool)> {
    (total > shown).then(|| (format!("  and {} more", total - shown), false))
}

/// Whether `change` is of a file that left what a snapshot covers and is
/// `unkept`, still there: nothing says it was deleted.
fn stayed(change: &Change, unkept: &BTreeSet<PathBuf>) -> bool {
    change.how == How::Deleted && unkept.contains(&change.path)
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

/// `changes` in a line: how each file changed, and its path. One of
/// `unkept` that a snapshot lacks is still there.
pub(super) fn named(changes: &[Change], unkept: &BTreeSet<PathBuf>) -> String {
    let names: Vec<String> = changes
        .iter()
        .map(|change| {
            let how = if stayed(change, unkept) {
                "no longer snapshotted"
            } else {
                how(change.how)
            };
            format!("{how} {}", shown(&change.path))
        })
        .collect();
    most(&names)
}

/// `changes` as the lines of a list: how each file changed, its path, and
/// the lines that came and left where it is text. One of `unkept` that a
/// snapshot lacks is still there.
pub(super) fn rows(changes: &[Change], unkept: &BTreeSet<PathBuf>) -> Vec<(String, bool)> {
    let mut rows: Vec<(String, bool)> = changes
        .iter()
        .take(LISTED)
        .map(|change| {
            let lines = match (change.how, change.lines) {
                _ if stayed(change, unkept) => {
                    let still = "(still there: no snapshot covers it now)";
                    return (
                        format!("  unknown  {}  {still}", shown(&change.path)),
                        false,
                    );
                }
                (_, None) => "(not text)".to_owned(),
                (How::Added, Some((came, _))) => format!("+{came}"),
                (How::Deleted, Some((_, left))) => format!("-{left}"),
                (How::Changed, Some((0, 0))) => "(its permissions)".to_owned(),
                (How::Changed, Some((came, left))) => format!("+{came} -{left}"),
            };
            let row = format!("  {:<7}  {}  {lines}", how(change.how), shown(&change.path));
            (row, false)
        })
        .collect();
    rows.extend(more(changes.len(), LISTED));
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
        _ if held => format!("(`{name}` did not change in {turn} or since)"),
        Ok(found) if found.is_dir() => format!("(`{name}` is a folder: name a file in it)"),
        // Nothing is known of a file that no snapshot holds.
        Ok(_) => format!("(no snapshot covers `{name}`: nothing shows whether it changed)"),
        Err(_) => format!("(`{name}` is no file here, and no snapshot holds one)"),
    })
}

/// How the file `path` changed in `step` and since, to the snapshot `now`
/// just taken, as lines under a heading for each: none when it differs
/// between none of those snapshots.
fn drawn_in(store: &Store, path: &Path, step: &Step, now: &str) -> Result<Vec<(String, bool)>> {
    let stays = !store.unkept(now, std::iter::once(path))?.is_empty();
    let mut lines = Vec::new();
    for (heading, from, to) in [
        (step.within(), step.before.as_str(), step.after.as_str()),
        ("Since then:".to_owned(), step.after.as_str(), now),
    ] {
        if let Some(drawn) = drawn(store, path, (from, to), stays)? {
            lines.push((heading, false));
            lines.extend(drawn.into_iter().map(|line| (line, false)));
        }
    }
    Ok(lines)
}

/// How the file `path` differs between the snapshots `from` and `to`, as
/// lines: none when it does not. One that `stays` is there now though the
/// snapshot just taken lacks it.
pub(super) fn drawn(
    store: &Store,
    path: &Path,
    (from, to): (&str, &str),
    stays: bool,
) -> Result<Option<Vec<String>>> {
    let changes = store.changes(from, to)?;
    let Some(change) = changes.into_iter().find(|change| change.path == path) else {
        return Ok(None);
    };
    let name = shown(path);
    let side = |tree: &str| -> Result<String> {
        let held = store.read(tree, path, SHOWN)?.unwrap_or_default();
        Ok(String::from_utf8_lossy(&held).into_owned())
    };
    let sides = if change.how == How::Deleted && stays {
        Err(anyhow::anyhow!(
            "it is still there: no snapshot covers it now"
        ))
    } else if change.lines.is_none() {
        Err(anyhow::anyhow!("it is not text"))
    } else {
        side(from).and_then(|old| Ok((old, side(to)?)))
    };
    Ok(Some(match sides {
        Ok((old, new)) => {
            let mut drawn = diff(&name, Some(&old), &new);
            if change.lines == Some((0, 0)) {
                drawn.push("  (its permissions changed)".to_owned());
            }
            drawn
        }
        Err(why) => vec![
            format!("± {name}"),
            format!("  ({})", printable_error(&why)),
        ],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_around_one_are_numbered_and_none_stand_for_a_line_that_is_not() {
        let text = "a\nb\nc\nd\ne\nf\ng\n";
        let numbered = |lines: &[&str]| Some(lines.iter().map(|l| (*l).to_owned()).collect());
        assert_eq!(
            around(text, 1),
            numbered(&["   1  a", "   2  b", "   3  c"])
        );
        assert_eq!(
            around(text, 4),
            numbered(&["   2  b", "   3  c", "   4  d", "   5  e", "   6  f"])
        );
        assert_eq!(
            around(text, 7),
            numbered(&["   5  e", "   6  f", "   7  g"])
        );
        for none in [0, 8, usize::MAX] {
            assert_eq!(around(text, none), None::<Vec<String>>, "{none}");
        }
    }

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const C: &str = "cccccccccccccccccccccccccccccccccccccccc";

    /// The lines of a turn, the files as `before` and `after` either side.
    fn turn(before: Option<&str>, after: Option<&str>) -> [Value; 2] {
        let asked = json!({ "by": "developer", "to": "fake", "text": "ask" });
        let answered = json!({ "by": "fake", "signed": "Fake", "text": "", "files": [] });
        [
            with(asked, "snapshot", before),
            with(answered, "snapshot", after),
        ]
    }

    /// Turns, each by the snapshots either side of it.
    type Sides = Vec<(String, String)>;

    /// What `rows` leave to put back, and to take back.
    fn left(rows: &[Value]) -> (Sides, Sides) {
        let files = Files::replay(rows);
        let sides = |step: &Step| (step.before.clone(), step.after.clone());
        (
            files.steps.iter().map(sides).collect(),
            files
                .undone
                .iter()
                .map(|undone| sides(&undone.step))
                .collect(),
        )
    }

    fn sides(turns: &[(&str, &str)]) -> Sides {
        let owned = |(before, after): &(&str, &str)| ((*before).to_owned(), (*after).to_owned());
        turns.iter().map(owned).collect()
    }

    /// An undo takes the last turn off what can be put back, and a redo
    /// puts it on again; one that names another turn than the last is a
    /// record that does not follow, which leaves nothing to put back.
    #[test]
    fn an_undo_or_a_redo_that_names_another_turn_leaves_nothing_to_put_back() {
        let mut rows = Vec::from(turn(Some(A), Some(B)));
        rows.extend(turn(Some(B), Some(C)));
        assert_eq!(left(&rows), (sides(&[(A, B), (B, C)]), sides(&[])));
        let undo = |of: &str| json!({ "told": "x", "undo": of, "was": C, "snapshot": B });
        let redo = |of: &str| json!({ "told": "x", "redo": of, "was": B, "snapshot": C });

        let wrong = [rows.clone(), vec![undo(A)]].concat();
        assert_eq!(left(&wrong), (sides(&[]), sides(&[])));
        rows.push(undo(B));
        assert_eq!(left(&rows), (sides(&[(A, B)]), sides(&[(B, C)])));
        let wrong = [rows.clone(), vec![redo(A)]].concat();
        assert_eq!(left(&wrong), (sides(&[]), sides(&[])));
        rows.push(redo(B));
        assert_eq!(left(&rows), (sides(&[(A, B), (B, C)]), sides(&[])));
        let wrong = [rows.clone(), vec![redo(B)]].concat();
        assert_eq!(left(&wrong), (sides(&[]), sides(&[])));
    }

    /// A turn with no snapshot on one side is not one to put back; an undo
    /// with none after it cannot be taken back; and a turn that changes
    /// files ends what could be taken back.
    #[test]
    fn a_turn_or_an_undo_missing_a_snapshot_is_not_put_back_or_taken_back() {
        let mut rows = Vec::from(turn(Some(A), None));
        rows.extend(turn(None, Some(B)));
        rows.extend(turn(Some(B), Some(B)));
        assert_eq!(left(&rows), (sides(&[]), sides(&[])));
        assert_eq!(Files::replay(&rows).quiet(), Some(B));

        rows.extend(turn(Some(B), Some(A)));
        rows.extend(turn(Some(A), Some(C)));
        let unseen = [
            rows.clone(),
            vec![json!({ "told": "x", "undo": A, "was": C })],
        ]
        .concat();
        // The turn before it is still one to put back.
        assert_eq!(left(&unseen), (sides(&[(B, A)]), sides(&[])));
        assert_eq!(Files::replay(&unseen).last, Last::Blind(C.to_owned()));

        rows.push(json!({ "told": "x", "undo": A, "was": C, "snapshot": A }));
        assert_eq!(left(&rows), (sides(&[(B, A)]), sides(&[(A, C)])));
        rows.extend(turn(Some(A), Some(A)));
        assert_eq!(left(&rows).1, sides(&[(A, C)]));
        rows.extend(turn(Some(A), Some(B)));
        assert_eq!(left(&rows), (sides(&[(B, A), (A, B)]), sides(&[])));
    }

    /// A turn begun or ended with no snapshot leaves nothing to say what
    /// changed the files since they were last seen, until they are seen
    /// with nothing going or a turn ends with them as they were then; and
    /// no snapshot is one to begin a turn from while the last one wanted
    /// was not taken.
    #[test]
    fn a_turn_with_no_snapshot_leaves_what_changed_since_with_nothing_to_say_how() {
        let last = |rows: &[Value]| Files::replay(rows).last;
        let quiet = |seen: &str| Last::Quiet(seen.to_owned());
        let blind = |seen: &str| Last::Blind(seen.to_owned());
        // Never seen, they are first seen where a snapshot is first named.
        assert_eq!(last(&turn(None, None)), Last::Never);
        assert_eq!(last(&turn(None, Some(A))), quiet(A));

        let mut rows = Vec::from(turn(Some(A), None));
        assert_eq!(last(&rows), blind(A));
        let back = [rows.clone(), Vec::from(turn(None, Some(A)))].concat();
        assert_eq!(last(&back), quiet(A));
        rows.extend(turn(None, Some(B)));
        assert_eq!(last(&rows), blind(A));
        assert_eq!(Files::replay(&rows).quiet(), None);
        let told = [rows.clone(), vec![json!({ "told": "x", "snapshot": C })]].concat();
        assert_eq!(last(&told), quiet(C));
        // A message is sent from the files as they were just seen.
        rows.push(turn(Some(C), None)[0].clone());
        assert_eq!(last(&rows), quiet(C));

        let mut files = Files::replay(&rows);
        assert_eq!(files.quiet(), Some(C));
        files.miss(&anyhow::anyhow!("why"), false);
        assert_eq!(files.quiet(), None);
        assert_eq!(files.why(), "why");
        assert_eq!(files.last, quiet(C));
    }

    /// What was seen of the files outside a turn moves on where they were
    /// last seen, a line with no snapshot does not, and a turn left
    /// unfinished is one to put back from when it was found so.
    #[test]
    fn what_is_told_of_the_files_moves_on_where_they_were_last_seen() {
        let mut rows = Vec::from(turn(Some(A), Some(A)));
        rows.push(json!({ "told": "x", "snapshot": B }));
        rows.push(json!({ "told": "x" }));
        rows.push(json!({ "handOver": "fake", "text": "x", "snapshot": C }));
        let files = Files::replay(&rows);
        assert_eq!((files.quiet(), files.seen()), (Some(B), true));
        assert!(!Files::replay(&turn(None, None)).seen());

        rows.push(turn(Some(B), None)[0].clone());
        assert!(Files::replay(&rows).begun.is_some());
        rows.push(json!({ "unfinished": "Fake", "snapshot": C }));
        let files = Files::replay(&rows);
        assert_eq!(left(&rows), (sides(&[(B, C)]), sides(&[])));
        assert!(files.begun.is_none() && files.steps.iter().all(|step| step.unfinished));
        assert_eq!(files.quiet(), Some(C));
    }
}
