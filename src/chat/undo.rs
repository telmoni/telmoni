//! Putting the files a turn changed back as they were, and taking that back:
//! only what the person said yes to, and never over what changed since.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use serde_json::{Value, json};

use super::Chat;
use super::changes::{ANYONE, Names, OUTSIDE, most, named, shown, some, unread};
use super::files::{Files, Renamed, Step, inside, places, read_paths, saved};
use super::folder::{BACK, hold};
use super::output::Output;
use super::questions::Asked;
use super::record::{before_deletion, millis, with};
use crate::acp::text;
use crate::snapshots::restore::{Back, Way, goes_with, nowhere, part, stands, tidy};
use crate::snapshots::{Change, Held, Store};
use crate::text::printable;

const SINCE: &str = "it changed again since";
const UNKEPT: &str = "no snapshot holds what is there now";
const BEFORE: &str = "it may have been here before that turn, where no snapshot covered it";
const OLDER: &str = "it is older than that turn, which may have moved it here";
const CUT_SHORT: &str = "was cut short";

/// Files to put back, as the person was shown them, or as a chat that was
/// cut short had begun to.
#[derive(Clone)]
pub(super) struct Plan {
    /// Whether it takes a putting back back.
    pub(super) redo: bool,
    /// The turn it is of.
    pub(super) turn: u64,
    pub(super) backs: Vec<Back>,
}

impl Plan {
    /// What the record calls it.
    fn key(&self) -> &'static str {
        if self.redo { "redo" } else { "undo" }
    }

    /// Says `how` it went, `name` being the turn it is of.
    fn went(&self, name: &str, how: &str) -> String {
        let what = if self.redo {
            "Taking back the undo"
        } else {
            "An undo"
        };
        format!("{what} of {name} {how}")
    }

    /// Says that it was cut short, where nothing says what it had done by
    /// then: its files are to be named after it.
    fn unknown(&self, name: &str) -> (String, Names) {
        let paths = self.backs.iter().map(|back| back.path.clone());
        let line = format!(
            "{}, and no snapshot tells which of these files it had put back: ",
            self.went(name, CUT_SHORT)
        );
        let names = paths.map(|path| (shown(&path), path)).collect();
        (line, Names::new(names))
    }
}

/// A putting back that was begun, and is not known to have ended.
#[derive(Clone)]
pub(super) struct Cut {
    pub(super) plan: Plan,
    /// What it named the files it kept beside others with.
    pub(super) token: String,
    /// The snapshot from just before it, and the notes on it.
    pub(super) was: String,
    pub(super) notes: Option<String>,
}

/// What can be recovered from a putting back that was cut short.
pub(super) struct Recovery {
    cut: Cut,
    /// Whether the snapshots say what each of its files was to be.
    known: bool,
    /// The files it had taken away that are kept beside what stands there.
    kept: Vec<PathBuf>,
}

impl Recovery {
    /// Only an operation with no recorded end can still need cleanup.
    fn clean_up(&mut self, files: &Files) {
        let cut = &self.cut;
        // Its files were by then as the other side of the turn has them.
        let notes = files.step(cut.plan.turn).and_then(|step| {
            let (before, after) = &step.notes;
            let notes = if cut.plan.redo { before } else { after };
            files.store.as_ref()?.notes(notes.as_ref()?).ok()
        });
        let notes = notes.unwrap_or_default();
        self.kept = tidy(&files.cwd, &cut.plan.backs, &cut.token, &notes);
    }

    /// The files kept, in a line where there are any.
    fn beside(&self) -> Option<String> {
        let names: Vec<String> = self.kept.iter().map(|path| shown(path)).collect();
        (!names.is_empty()).then(|| {
            format!(
                "what stood where a file was put back, and no snapshot is known to hold, is kept \
                 as {}",
                most(&names)
            )
        })
    }
}

/// How a file of a turn stands, for putting it back.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stand {
    /// As the turn left it, or its undo.
    Ready,
    /// As the turn left it, its agent having reported no such change.
    Unsaid,
    /// It is left as it is, and why.
    Stays(String),
}

impl Files {
    /// What is in the place of `back`, the files being as `now` has them. ⚠
    /// What an undo put back can be ignored by now, and so in no snapshot
    /// since: a `redo` knows it by what was put there.
    fn is_now<'a>(
        &self,
        back: &'a Back,
        redo: bool,
        now: &'a BTreeMap<PathBuf, Held>,
    ) -> Option<&'a Held> {
        let put = back.from.as_ref().filter(|_| redo);
        let as_put = |put: &&Held| stands(&self.cwd, &back.path, Some(put));
        now.get(&back.path).or_else(|| put.filter(as_put))
    }

    /// How each file that `step` changed stands, the files being as `now`
    /// has them: for its undo, or, for the files `redo` names, for taking
    /// that back. One that is already as it would be left is passed over.
    fn standing(
        &self,
        step: &Step,
        redo: Option<&BTreeSet<PathBuf>>,
        now: &BTreeMap<PathBuf, Held>,
    ) -> Result<Vec<(Back, Stand)>> {
        let (Some(store), Some((before, after))) = (&self.store, step.changed()) else {
            return Ok(Vec::new());
        };
        // Unknown, anything new may have been there before.
        let notes = self.notes(step.notes.0.as_ref());
        let mut older = BTreeSet::new();
        let mut files = Vec::new();
        for change in store.changes(before, after)? {
            let wanted = match redo {
                Some(paths) => paths.contains(&change.path),
                None => !step.back.contains(&change.path),
            };
            let said = step.edited.contains(&change.path);
            // ⚠ Nothing says who changed the others during a review: they are
            // not among what it can put back.
            if !wanted || step.review && !said {
                continue;
            }
            let unsaid = redo.is_none() && !said;
            // One put back since is new, whatever it was as the turn ended.
            if unsaid && (step.older.contains(&change.path) || store.older(&change, step.since())) {
                older.insert(change.path.clone());
            }
            let back = back(change, redo.is_some());
            let is = self.is_now(&back, redo.is_some(), now);
            let hidden = is.is_none() && store.there(&back.path);
            if is == back.to.as_ref() && !hidden {
                continue;
            }
            let new = back.to.is_none() && redo.is_none();
            let stand = if hidden {
                Stand::Stays(UNKEPT.to_owned())
            } else if is != back.from.as_ref() {
                Stand::Stays(SINCE.to_owned())
            } else if new && notes.as_ref().is_none_or(|notes| notes.passed(&back.path)) {
                Stand::Stays(BEFORE.to_owned())
            } else if unsaid {
                Stand::Unsaid
            } else {
                Stand::Ready
            };
            files.push((back, stand));
        }
        if files.is_empty() {
            return Ok(files);
        }
        // What the files hold that are already as they are to be.
        let kept = store.entries(if redo.is_some() { after } else { before })?;
        let kept = kept
            .into_iter()
            .filter(|(path, held)| now.get(path) == Some(held));
        let kept: BTreeSet<String> = kept.map(|(_, (_, held))| held).collect();
        let backs: Vec<Back> = files.iter().map(|(back, _)| back.clone()).collect();
        // One that stays may keep another, until none does.
        loop {
            let stood: Vec<Stand> = files.iter().map(|(_, stand)| stand.clone()).collect();
            let (mut rest, mut backs) = (files.as_mut_slice(), backs.as_slice());
            while !rest.is_empty() {
                let many = part(backs.iter().map(|back| back.path.as_path()));
                let (these, others) = rest.split_at_mut(many);
                let (part, after) = backs.split_at(many);
                together(store, these, part);
                (rest, backs) = (others, after);
            }
            both_names(&mut files, &step.renamed);
            moved(&mut files, &older, &kept);
            if files.iter().map(|(_, stand)| stand).eq(&stood) {
                return Ok(files);
            }
        }
    }
}

impl Files {
    fn step(&self, turn: u64) -> Option<&Step> {
        self.steps.iter().find(|step| step.turn == turn)
    }

    /// The path restored for a reported edit, if it is still undone.
    pub(super) fn back_as(&self, turn: u64, name: &Path) -> Option<&PathBuf> {
        let step = self.step(turn)?;
        if step.back.is_empty() {
            return None;
        }
        if let Some(path) = inside(&self.cwd, name) {
            if let Some(target) = step.aliases.get(&path) {
                return step.back.get(target);
            }
            if step.edited.contains(&path) {
                return step.back.get(&path);
            }
        }
        // Older records did not keep the target of a reported link.
        places(&self.cwd, name)
            .iter()
            .find_map(|path| step.back.get(path))
    }

    /// The same of the file at `path` itself: ⚠ a link is not back because
    /// the file it leads to is.
    pub(super) fn is_back(&self, turn: u64, path: &Path) -> bool {
        self.step(turn).is_some_and(|step| step.back.contains(path))
    }

    /// What putting back as `plan` says is to do to each of its files: none
    /// where the snapshots cannot say it of all of them.
    fn planned(&self, plan: &Plan) -> Option<Vec<Back>> {
        let (before, after) = self.step(plan.turn)?.changed()?;
        let changes = self.store.as_ref()?.changes(before, after).ok()?;
        let wanted: BTreeSet<&Path> = plan.backs.iter().map(|back| back.path.as_path()).collect();
        let changes = changes.into_iter();
        let its = changes.filter(|change| wanted.contains(change.path.as_path()));
        let backs: Vec<Back> = its.map(|change| back(change, plan.redo)).collect();
        (backs.len() == plan.backs.len()).then_some(backs)
    }

    /// Tidies up after a putting back the chat was cut short in the middle
    /// of: what it had taken away is where it was. None where there is none.
    pub(super) fn tidied(&mut self) -> Option<Recovery> {
        let mut recovery = self.recovery()?;
        recovery.clean_up(self);
        Some(recovery)
    }

    /// Checking a plan again after reopening must leave the working directory alone.
    fn recovery(&mut self) -> Option<Recovery> {
        let mut cut = self.cut.clone()?;
        self.open();
        // By the paths in the record alone where no snapshot can be read.
        let planned = self.planned(&cut.plan);
        let known = planned.is_some();
        cut.plan.backs = planned.unwrap_or(cut.plan.backs);
        Some(Recovery {
            cut,
            known,
            kept: Vec::new(),
        })
    }
}

/// Reopening records an end even when only some files went back. Replay
/// through the start to keep the whole plan: one file may have held what
/// another was to get.
fn last_restore(lines: &[Value]) -> Result<Option<(Files, bool)>> {
    // Either field identifies a start even if the other was damaged.
    let Some(start) = lines
        .iter()
        .rposition(|row| row.get("restoring").is_some() || row.get("of").is_some())
    else {
        return Ok(None);
    };
    let files = Files::replay(&lines[..=start]);
    let cut = files
        .cut
        .as_ref()
        .context("the undo or redo record is damaged")?;
    let plan = &cut.plan;
    let begun = &lines[start];
    ensure!(
        begun["restoring"] == plan.key()
            && !plan.backs.is_empty()
            && begun["paths"]
                .as_array()
                .is_some_and(|paths| paths.len() == plan.backs.len()),
        "the undo or redo record is damaged"
    );
    let Some(end) = lines[start + 1..].iter().find(|row| {
        row.get("undo").is_some() || row.get("redo").is_some() || row.get("paths").is_some()
    }) else {
        return Ok(Some((files, true)));
    };
    let done = read_paths(end.get("paths"));
    let wanted = read_paths(begun.get("paths"));
    ensure!(
        end[plan.key()] == plan.turn
            && end["paths"]
                .as_array()
                .is_some_and(|paths| paths.len() == done.len())
            && done.is_subset(&wanted),
        "the end of the undo or redo record is damaged"
    );
    if done == wanted {
        return Ok(None);
    }
    Ok(Some((files, false)))
}

/// Tidies up an interrupted undo or redo before forgetting a chat. ⚠ Even
/// after cleanup, keep the chat if only its snapshots hold a file's contents.
pub fn finish(
    record: &Path,
    snapshots: &Path,
    environment: Vec<(&'static str, OsString)>,
) -> Result<Vec<String>> {
    let by_hand = format!(
        "To delete it by hand, remove the record {} and the snapshots in {}",
        shown(record),
        shown(snapshots)
    );
    let keep = |why: anyhow::Error| anyhow::anyhow!("{why:#}. The chat is kept. {by_hand}");
    let lines = before_deletion(record).map_err(keep)?;
    let Some((files, interrupted)) = last_restore(&lines).map_err(keep)? else {
        return Ok(Vec::new());
    };
    // The first row says where the chat was held.
    let cwd = lines
        .first()
        .and_then(|row| text(row, "cwd"))
        .map(Path::new)
        .filter(|cwd| cwd.is_absolute())
        .context("the start of the chat's record is damaged")
        .map_err(keep)?;
    // ⚠ Before anything is opened: that would leave snapshots where there were
    // none, for the next time the chat is to be forgotten.
    let held = interrupted.then(|| hold(cwd));
    if matches!(held, Some(None)) {
        bail!(
            "an undo or redo of this chat was cut short, and is tidied up first: an agent of \
             another chat is at work in {} now, or in a folder around it or in it. The chat is \
             kept: forget it once that is over",
            shown(cwd)
        );
    }
    let stored = snapshots
        .try_exists()
        .context("could not check the snapshots")
        .map_err(keep)?;
    let mut files = files.kept_in(Some((snapshots.to_owned(), environment)), cwd);
    let mut recovery = files
        .recovery()
        .context("the undo or redo record is damaged")
        .map_err(keep)?;
    let turn = recovery.cut.plan.turn;
    let name = files.step(turn).map_or_default(Step::name);
    // One the record says is over may only have failed on a file.
    let (how, needs) = if interrupted {
        (CUT_SHORT, "tidy up in")
    } else {
        ("left some files as they were", "look in")
    };
    let what = recovery.cut.plan.went(&name, how);
    if !cwd.is_dir() {
        bail!(
            "{what}, and its folder {} is not there to {needs}, so the chat is kept: to forget \
             it all the same, make an empty folder there first",
            shown(cwd)
        );
    }
    // ⚠ Before anything keeps the chat: once its record is deleted by hand,
    // nothing says which file it was that had been taken away.
    if interrupted {
        recovery.clean_up(&files);
    }
    // Recreating a missing folder empty explicitly allows forgetting it, also
    // where its snapshots can be read and tell what was not put back.
    let empty = std::fs::read_dir(cwd).is_ok_and(|mut held| held.next().is_none());
    if stored && !recovery.known && !empty {
        let why = if files.open() {
            "the record or the snapshots may be damaged".to_owned()
        } else {
            files.why()
        };
        return Err(keep(anyhow::anyhow!(
            "{what}, and the snapshots of its files could not be read: {why}"
        )));
    }
    let plan = &recovery.cut.plan;
    let homes = if empty {
        Vec::new()
    } else {
        nowhere(cwd, &plan.backs)
    };
    if !interrupted && homes.is_empty() {
        return Ok(Vec::new());
    }
    let (done, not): (Vec<&Back>, Vec<&Back>) = plan
        .backs
        .iter()
        .partition(|back| stands(cwd, &back.path, back.to.as_ref()));
    let named = |backs: &[&Back]| match backs {
        [] => "none".to_owned(),
        _ => {
            let names: Vec<String> = backs.iter().map(|back| shown(&back.path)).collect();
            most(&names)
        }
    };
    let came = if recovery.known {
        format!(
            "{what}. Put back: {}. Not put back: {}",
            named(&done),
            named(&not)
        )
    } else {
        let (line, names) = plan.unknown(&name);
        line + &names.said
    };
    if !homes.is_empty() {
        let homes: Vec<String> = homes.into_iter().map(shown).collect();
        bail!(
            "{came}. Only this chat's snapshots still hold what is to be in {}, so the chat is \
             kept: telmoni resume reopens it, and /{} then tries the rest again. {by_hand}",
            most(&homes),
            plan.key()
        );
    }
    Ok(recovery.beside().into_iter().chain([came]).collect())
}

impl Step {
    /// Why a file of it is left as it is, in a few words.
    fn left(&self, (back, stand): &(Back, Stand)) -> String {
        let why = match stand {
            Stand::Stays(why) => printable(why),
            _ if self.unfinished.is_some() => "nothing says who changed it".to_owned(),
            _ => format!("it changed in a way {} did not report", self.by),
        };
        format!("{} ({why})", shown(&back.path))
    }

    /// The lines that say how each of `files` would be put back or left:
    /// ⚠ every one is named, however many there are.
    fn asked_of(&self, files: &[(Back, Stand)], redo: bool, all: bool) -> Vec<String> {
        let mut lines = Vec::new();
        let mut section = |heading: String, wanted: &dyn Fn(&Stand) -> Option<bool>| {
            let mut rows = files.iter().filter_map(|(back, stand)| {
                let path = shown(&back.path);
                Some(match (wanted(stand)?, stand) {
                    (true, _) => format!("  {path}  {}", does(back)),
                    (false, Stand::Stays(why)) => format!("  {path}  {}", printable(why)),
                    (false, _) => format!("  {path}"),
                })
            });
            if let Some(first) = rows.next() {
                lines.extend([heading, first]);
                lines.extend(rows);
            }
        };
        let (name, by) = (self.name(), &self.by);
        let unfinished = self.unfinished.is_some();
        let heading = match (redo, unfinished) {
            (true, _) => format!("To take back the undo of {name}:"),
            (false, true) => {
                format!("To put back what changed since {name} began, by it or outside it:")
            }
            (false, false) => format!("To put back what {name} changed:"),
        };
        let whole = all && unfinished;
        section(heading, &|stand| {
            (*stand == Stand::Ready || whole && *stand == Stand::Unsaid).then_some(true)
        });
        if all && !whole {
            section(
                format!("These too, which changed in ways {by} did not report ({ANYONE}):"),
                &|stand| (*stand == Stand::Unsaid).then_some(true),
            );
        } else if !whole {
            section(
                format!(
                    "Left as they are, since they changed in ways {by} did not report \
                     ({ANYONE}); /undo all asks about them too:"
                ),
                &|stand| (*stand == Stand::Unsaid).then_some(false),
            );
        }
        section("Left as they are:".to_owned(), &|stand| {
            matches!(stand, Stand::Stays(_)).then_some(false)
        });
        lines
    }
}

impl Chat<'_> {
    /// Shows the files that would be put back as they were before the last
    /// turn some can be put back of, and asks whether to: those its agent
    /// reported it changed, and with `all` the others that changed in it.
    pub(super) fn undo(&mut self, screen: &mut Output<'_, '_>, all: bool) -> Result<()> {
        self.put_back_offered(screen, false, all)
    }

    /// Shows the files the last putting back would be taken back in, and
    /// asks whether to.
    pub(super) fn redo(&mut self, screen: &mut Output<'_, '_>) -> Result<()> {
        self.put_back_offered(screen, true, false)
    }

    /// Shows what the last `/undo`, or `/redo`, that there is something
    /// left to do of would do, with what it leaves alone and why, and asks.
    fn put_back_offered(
        &mut self,
        screen: &mut Output<'_, '_>,
        redo: bool,
        all: bool,
    ) -> Result<()> {
        let Some(now) = self.look(screen)? else {
            return self.no_snapshot(screen);
        };
        let Some(held) = self.files.store.as_ref().map(|store| store.entries(&now)) else {
            return self.no_snapshot(screen);
        };
        let held = match held {
            Ok(held) => held,
            Err(why) => return unread(screen, &why),
        };
        let of = |turn: u64| self.files.steps.iter().find(move |step| step.turn == turn);
        let turns: Vec<(&Step, Option<&BTreeSet<PathBuf>>)> = if redo {
            let undone = self.files.undone.iter().rev();
            undone
                .filter_map(|(turn, paths)| Some((of(*turn)?, Some(paths))))
                .collect()
        } else {
            self.files
                .steps
                .iter()
                .rev()
                .map(|step| (step, None))
                .collect()
        };
        // What is passed over on the way to one with something to do.
        let mut passed = Vec::new();
        let mut unsaid = false;
        for (step, paths) in turns {
            let files = match self.files.standing(step, paths, &held) {
                Ok(files) => files,
                Err(why) => return unread(screen, &why),
            };
            unsaid |= files.iter().any(|(_, stand)| *stand == Stand::Unsaid);
            let goes = |stand: &Stand| *stand == Stand::Ready || all && *stand == Stand::Unsaid;
            if files.iter().any(|(_, stand)| goes(stand)) {
                passed.extend(step.asked_of(&files, redo, all));
                passed.extend(self.uncovered(step).filter(|_| !redo));
                let lines: Vec<(String, bool)> =
                    passed.into_iter().map(|line| (line, false)).collect();
                let plan = Plan {
                    redo,
                    turn: step.turn,
                    backs: files
                        .into_iter()
                        .filter(|(_, stand)| goes(stand))
                        .map(|(back, _)| back)
                        .collect(),
                };
                return self.offer(screen, &lines, plan);
            }
            if !files.is_empty() {
                let left: Vec<String> = files.iter().map(|file| step.left(file)).collect();
                passed.push(format!(
                    "Nothing of {} can go back now: {}",
                    step.name(),
                    most(&left)
                ));
            }
        }
        if unsaid && !all {
            passed.push(
                "/undo all asks about the files that changed in ways no agent reported.".to_owned(),
            );
        }
        let lines: Vec<(String, bool)> = passed.iter().map(|line| (line.clone(), false)).collect();
        screen.listed(&lines)?;
        screen.aside(match (redo, passed.is_empty()) {
            (true, true) => "(no /undo to take back)",
            (true, false) => "(nothing to take back)",
            (false, true) => "(no turn in this chat has changed a file to put back)",
            (false, false) => "(nothing to put back)",
        })
    }

    /// Shows `lines`, which name every file `plan` is about, and asks for a
    /// yes to it.
    fn offer(
        &mut self,
        screen: &mut Output<'_, '_>,
        lines: &[(String, bool)],
        plan: Plan,
    ) -> Result<()> {
        screen.asked(lines)?;
        let these = match plan.backs.len() {
            1 => "this file".to_owned(),
            n => format!("these {n} files"),
        };
        let question = if plan.redo {
            format!("Take that back in {these}")
        } else {
            format!("Put {these} back")
        };
        let question = format!("? {question}? yes does; no leaves every file as it is");
        self.ask(screen, &question, Asked::PutBack(plan))
    }

    /// Puts the files of `plan` back, the person having said yes, if they
    /// are still as they were shown. ⚠ What is about to be done is on the
    /// disk before any file changes, so that a chat cut short in the middle
    /// says so when it is reopened.
    pub(super) fn put_back(&mut self, screen: &mut Output<'_, '_>, plan: Plan) -> Result<()> {
        if !self.alone(screen, None, &BACK)? || !self.holds(screen, None, &BACK)? {
            return Ok(());
        }
        let Some(was) = self.look(screen)? else {
            let why = self.files.why();
            return screen.note(&format!(
                "(nothing was put back: no snapshot of the files could be taken first: {why})"
            ));
        };
        let held = match self.files.store.as_ref().map(|store| store.entries(&was)) {
            Some(Ok(held)) => held,
            Some(Err(why)) => return unread(screen, &why),
            None => return self.no_snapshot(screen),
        };
        let as_shown =
            |back: &Back| self.files.is_now(back, plan.redo, &held) == back.from.as_ref();
        if !plan.backs.iter().all(as_shown) {
            return screen.note(
                "(nothing was put back: the files changed after you were shown what would be)",
            );
        }
        let cut = Cut {
            token: format!("{}-{}", std::process::id(), millis()),
            plan,
            notes: self.files.noted(Some(&was)),
            was,
        };
        let paths: Vec<Value> = cut
            .plan
            .backs
            .iter()
            .map(|back| saved(&back.path))
            .collect();
        let row = json!({
            "restoring": cut.plan.key(),
            "of": cut.plan.turn, "token": cut.token, "was": cut.was, "paths": paths,
        });
        let row = with(row, "notes", cut.notes.as_ref());
        if let Err(why) = self.record.checkpoint(&row) {
            return screen.note(&format!(
                "(nothing was put back: were it cut short, nothing would say so: {})",
                printable(&format!("{why:#}"))
            ));
        }
        let left = match (&self.files.store, self.files.step(cut.plan.turn)) {
            (Some(store), Some(step)) => {
                let notes = if cut.plan.redo {
                    &step.notes.1
                } else {
                    &step.notes.0
                };
                let notes = notes.as_ref().and_then(|notes| store.notes(notes).ok());
                store.put_back(
                    &cut.plan.backs,
                    &Way {
                        token: &cut.token,
                        since: step.since(),
                        notes: &notes.unwrap_or_default(),
                        renamed: &step.renamed,
                    },
                )
            }
            _ => return self.no_snapshot(screen),
        };
        let now = self.snapshot(screen)?;
        self.restored(screen, &cut, &left, now.as_deref(), false)
    }

    /// Records and tells what `cut` did: put back all its files but those
    /// `left`, each with why, the files now as the snapshot `now` has them.
    fn restored(
        &mut self,
        screen: &mut Output<'_, '_>,
        cut: &Cut,
        left: &[(PathBuf, String)],
        now: Option<&str>,
        short: bool,
    ) -> Result<()> {
        let plan = &cut.plan;
        let name = self.files.step(plan.turn).map_or_default(Step::name);
        let done = |back: &&Back| !left.iter().any(|(path, _)| *path == back.path);
        let done: BTreeMap<&Path, &Back> = plan
            .backs
            .iter()
            .filter(done)
            .map(|back| (back.path.as_path(), back))
            .collect();
        let not = left.iter().map(|(path, why)| {
            let said = format!("{} ({})", shown(path), printable(why));
            (said, path.clone())
        });
        let not = Names::new(not.collect());
        let back: Vec<Value> = done.keys().map(|path| saved(path)).collect();
        let row = json!({ plan.key(): plan.turn, "paths": back });
        let row = with(row, "asked", self.record.asked_in(plan.turn));
        let row = with(row, "snapshot", now);
        let row = with(row, "notes", self.files.noted(now));
        if done.is_empty() {
            // Said to be over all the same: nothing is left to recover.
            self.files.heed(&row);
            self.record.write(&row);
            let cut = if short {
                " before it was cut short"
            } else {
                ""
            };
            screen.note(&format!("(no file was put back{cut}: {})", not.said))?;
        } else {
            let files = some(done.len(), "file");
            let names = done.keys().map(|path| (shown(path), path.to_path_buf()));
            let mut names = Names::new(names.collect());
            let line = if plan.redo {
                format!(
                    "The developer took back the undo of {name}, leaving {files} as before that \
                     undo: "
                )
            } else {
                format!(
                    "The developer undid {name} in the files, putting {files} back as before it: "
                )
            };
            if !not.files.is_empty() {
                names
                    .said
                    .push_str(&format!("; not put back: {}", not.said));
                names.files.extend(not.files);
            }
            if short {
                let said = "; the chat was cut short in the middle of it";
                names.said.push_str(said);
            }
            self.tell(screen, line, names, row)?;
        }
        let since = now.and_then(|now| {
            let changes = self.files.store.as_ref()?.changes(&cut.was, now).ok()?;
            let theirs = |change: &Change| match done.get(change.path.as_path()) {
                Some(back) => change.is != back.to,
                None => true,
            };
            let changes: Vec<Change> = changes.into_iter().filter(theirs).collect();
            let before = self.files.notes(cut.notes.as_ref());
            let unsure = self.unsure(before, None, now, &changes)?;
            (!changes.is_empty()).then(|| (now, named(&changes, &unsure)))
        });
        if let Some((now, names)) = since {
            let row = json!({ "snapshot": now });
            self.tell(screen, OUTSIDE.to_owned(), names, row)?;
        }
        if now.is_none() {
            self.missed(screen)?;
        }
        if done.is_empty() {
            return Ok(());
        }
        self.shared_again(screen)?;
        let again = match (left.is_empty(), plan.redo) {
            (true, false) => "/redo takes that back; ",
            (true, true) => "",
            (false, false) => "/undo tries the rest again, /redo takes that back; ",
            (false, true) => "/redo tries the rest again; ",
        };
        screen.aside(&format!(
            "({again}each agent is told when it is next sent a message)"
        ))
    }

    /// Finishes with a putting back that the chat was cut short in the
    /// middle of: tidies up what that left, and tells and records what it
    /// had done, or that nothing says so.
    pub(super) fn recover(&mut self, screen: &mut Output<'_, '_>) -> Result<()> {
        let Some(tidied) = self.files.tidied() else {
            return Ok(());
        };
        if let Some(line) = tidied.beside() {
            screen.note(&format!("({line})"))?;
        }
        let cut = &tidied.cut;
        let now = self.snapshot(screen)?;
        if !tidied.known {
            let name = self.files.step(cut.plan.turn).map_or_default(Step::name);
            // None is said to be back: the next /undo passes over those that are.
            let row = json!({ cut.plan.key(): cut.plan.turn, "paths": [] });
            let row = with(row, "asked", self.record.asked_in(cut.plan.turn));
            let row = with(row, "snapshot", now.as_deref());
            let row = with(row, "notes", self.files.noted(now.as_deref()));
            let (line, names) = cut.plan.unknown(&name);
            self.tell(screen, line, names, row)?;
            return self.missed(screen);
        }
        let not = |back: &&Back| !stands(&self.files.cwd, &back.path, back.to.as_ref());
        let left = cut.plan.backs.iter().filter(not);
        let left: Vec<(PathBuf, String)> = left
            .map(|back| (back.path.clone(), "it had not come to it".to_owned()))
            .collect();
        self.restored(screen, cut, &left, now.as_deref(), true)
    }
}

/// Settles how those of `files` stand that hold what a file is to hold again,
/// or are `older` than the turn that left them so: ⚠ one may be the only one
/// there is, moved here from where no snapshot looks. It goes only where what
/// it holds is `kept`, or comes back too, as where it was renamed.
fn moved(files: &mut [(Back, Stand)], older: &BTreeSet<PathBuf>, kept: &BTreeSet<String>) {
    // Which file is to hold each content, and whether one will.
    let mut homes: BTreeMap<String, (PathBuf, bool)> = BTreeMap::new();
    for (back, stand) in files.iter() {
        if let Some((_, held)) = &back.to {
            let home = homes.entry(held.clone());
            let home = home.or_insert_with(|| (back.path.clone(), false));
            let same = back.from.as_ref().is_some_and(|(_, from)| from == held);
            home.1 |= same || !matches!(stand, Stand::Stays(_));
        }
    }
    for (back, stand) in files.iter_mut() {
        let Some((_, held)) = &back.from else {
            continue;
        };
        let home = homes.get(held);
        let safe = kept.contains(held) || home.is_some_and(|(_, comes)| *comes);
        if safe || matches!(stand, Stand::Stays(_)) {
            continue;
        }
        if older.contains(&back.path) {
            *stand = Stand::Stays(OLDER.to_owned());
        } else if let Some((home, _)) = home {
            *stand = Stand::Stays(goes_with(&shown(home)));
        }
    }
}

/// Settles how `files`, which are put back together or not at all, stand:
/// one that stays keeps the others as they are.
fn together(store: &Store, files: &mut [(Back, Stand)], part: &[Back]) {
    for (back, stand) in files.iter_mut() {
        if !matches!(stand, Stand::Stays(_))
            && let Some(why) = store.obstacle(back, part)
        {
            *stand = Stand::Stays(why);
        }
    }
    let stays = files
        .iter()
        .find(|(_, stand)| matches!(stand, Stand::Stays(_)));
    let stays = stays.map(|(back, _)| shown(&back.path));
    let unsaid = files.iter().any(|(_, stand)| *stand == Stand::Unsaid);
    for (_, stand) in files.iter_mut() {
        match (&stays, &stand) {
            (_, Stand::Stays(_)) => {}
            (Some(name), _) => *stand = Stand::Stays(goes_with(name)),
            (None, _) if unsaid => *stand = Stand::Unsaid,
            (None, _) => {}
        }
    }
}

/// Settles how the two names of each of the `renamed` stand among `files`: ⚠
/// where one stays the other does, or what the file held would be nowhere,
/// or there twice.
fn both_names(files: &mut [(Back, Stand)], renamed: &[Renamed]) {
    let pairs = renamed.iter().flat_map(|(was, is)| [(was, is), (is, was)]);
    for (one, other) in pairs {
        let stays =
            |(back, stand): &(Back, Stand)| back.path == *one && matches!(stand, Stand::Stays(_));
        if !files.iter().any(stays) {
            continue;
        }
        for (back, stand) in files.iter_mut() {
            if back.path == *other && !matches!(stand, Stand::Stays(_)) {
                *stand = Stand::Stays(goes_with(&shown(one)));
            }
        }
    }
}

/// What putting back the file `change` tells of is to do, or taking that
/// back.
fn back(change: Change, redo: bool) -> Back {
    let (from, to) = if redo {
        (change.was, change.is)
    } else {
        (change.is, change.was)
    };
    Back {
        path: change.path,
        from,
        to,
    }
}

/// What putting `back` back does to the file.
fn does(back: &Back) -> &'static str {
    match (&back.from, &back.to) {
        (_, None) => "is deleted",
        (None, _) => "comes back",
        _ => "goes back to how it was",
    }
}
