//! What is known of the files here: the snapshots taken either side of each
//! turn, which of the changes its agent reported, and what was put back
//! since. All of it is read again from the record as a chat is reopened.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::changes::quoted;
use super::names::as_name;
use super::record::from_person;
use super::undo::{Cut, Plan};
use crate::acp::text;
use crate::snapshots::git::{covered, ignored, ignored_among};
use crate::snapshots::restore::Back;
use crate::snapshots::{Change, Held, How, Notes, Store, bytes, path_of};
use crate::text::printable;

/// The most of a file that is read to tell whether its agent's reports
/// account for how it changed, in bytes.
const COMPARED: u64 = 1 << 22;

/// The most a file may have become by what an agent reported, where a
/// piece of text it replaced was there more than once.
const GUESSES: usize = 16;

/// The most often such a piece can be there to be taken as replaced
/// everywhere at once.
const TIMES: usize = 1 << 14;

/// How a turn ended where no snapshot shows what the files were then.
const CUT: &str = "never finished";
const UNSEEN: &str = "ended with no snapshot of the files taken then";

/// What does not show at the end of a line.
const BLANK: [char; 3] = [' ', '\t', '\r'];

/// A change an agent said it made to a file: the text it replaced, none
/// for all of it, and the text it put there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Edit {
    pub(super) path: String,
    pub(super) old: Option<String>,
    pub(super) new: String,
}

impl Edit {
    /// Whether it changes nothing, as where a file is renamed and no more.
    fn says_nothing(&self) -> bool {
        self.new.is_empty() && self.old.as_deref().is_some_and(str::is_empty)
    }

    /// Whether it may be `whole` said by halves, as an agent does that says
    /// a change while it still writes it: the text it puts there comes last.
    pub(super) fn begins(&self, whole: &Self) -> bool {
        let [old, all] = [self, whole].map(|edit| edit.old.as_deref().unwrap_or_default());
        whole.path.starts_with(&self.path)
            && if self.new.is_empty() {
                all.starts_with(old)
            } else {
                old == all && whole.new.starts_with(&self.new)
            }
    }

    /// What `held` may be after it, each text as `read` has it: nothing
    /// where it does not fit. First what it is with every such piece of it
    /// replaced, then with one or another, each made as it is asked for.
    fn made<'h>(&self, held: &'h str, read: Read) -> impl Iterator<Item = String> + use<'h> {
        let new = read(&self.new);
        let old = self.old.as_deref().filter(|old| !old.is_empty());
        let old = old.map(read);
        let mut every = Vec::new();
        let mut places = Vec::new();
        if self.says_nothing() {
            every.push(held.to_owned());
        } else if old.is_none() {
            every.push(new.clone());
        }
        // A line that goes may take its end with it.
        let line = old.as_ref().filter(|old| !old.ends_with('\n'));
        let line = line.filter(|_| new.is_empty());
        let line = line.map(|old| format!("{old}\n"));
        for old in line.into_iter().chain(old) {
            // ⚠ Counted before it is made: a short piece can be there a
            // million times, and what goes in its place be as long.
            let times = held.matches(&old).take(TIMES + 1).count();
            let more = new.len().saturating_sub(old.len());
            let fits = |times| {
                let whole = more.saturating_mul(times).saturating_add(held.len());
                whole as u64 <= COMPARED
            };
            if (1..=TIMES).contains(&times) && fits(times) {
                every.push(read(&held.replace(&old, &new)));
            }
            if times > 1 && fits(1) {
                let at = held.match_indices(&old).take(GUESSES);
                places.extend(at.map(|(at, old)| at..at + old.len()));
            }
        }
        let one = places.into_iter().filter_map(move |place| {
            let (head, tail) = (held.get(..place.start)?, held.get(place.end..)?);
            Some(read(&[head, &new, tail].concat()))
        });
        every.into_iter().chain(one)
    }
}

/// How a text is taken as two are held against each other.
type Read = fn(&str) -> String;

/// `text` without what does not show at the ends of its lines. ⚠ Its own
/// end stays: that can be within a line.
fn plain(text: &str) -> String {
    let lines = text.split_inclusive('\n');
    let lines = lines.flat_map(|line| match line.strip_suffix('\n') {
        Some(line) => [line.trim_end_matches(BLANK), "\n"],
        None => [line, ""],
    });
    lines.collect()
}

/// The changes a call said it makes to one file, each time it said them.
type Said<'e> = Vec<Vec<&'e Edit>>;

/// What was reported of one file: by which calls, and what each said.
type Reports<'e> = Vec<(usize, Said<'e>)>;

/// The two names of a file that was renamed: the one it had, and has.
pub(super) type Renamed = (PathBuf, PathBuf);

/// What a turn did to the files here, by the snapshots either side of it.
pub(super) struct Account {
    /// Those that hold what their agent said it made of them, or that no
    /// snapshot covers since.
    pub(super) edited: Vec<PathBuf>,
    /// Those of them that it said it renamed.
    pub(super) renamed: Vec<Renamed>,
    /// The others, but for any that a snapshot on one side does not cover:
    /// nothing says that it came, or what became of it.
    pub(super) others: Vec<Change>,
    /// Those of the others that hold what is older than the turn.
    pub(super) older: Vec<PathBuf>,
    /// Every file that differs; and those the snapshot before holds, where
    /// something was reported of another.
    changed: BTreeSet<PathBuf>,
    held: BTreeSet<PathBuf>,
}

impl Account {
    /// Whether the file `name` of the folder `cwd`, which an agent said it
    /// changed, did change. ⚠ Where no snapshot covers it that is the word
    /// of the call that said so, once it is `done`.
    pub(super) fn made(&self, cwd: &Path, name: &str, done: bool) -> bool {
        let places = places(cwd, name);
        places.iter().any(|place| self.changed.contains(place))
            || done && unseen(cwd, name, |place| self.held.contains(place))
    }

    /// Whether the file `name` of the folder `cwd` has another name by now.
    pub(super) fn renamed_from(&self, cwd: &Path, name: &str) -> bool {
        let places = places(cwd, name);
        self.renamed.iter().any(|(was, _)| places.contains(was))
    }

    /// A reported name that led through a link to a changed file. The link
    /// may point elsewhere by the time the user asks about this turn.
    pub(super) fn alias(&self, cwd: &Path, name: &str) -> Option<(PathBuf, PathBuf)> {
        let at = cwd.join(name);
        let target = real(&at).filter(|target| *target != at)?;
        let path = inside(cwd, Path::new(name))?;
        let target = inside(cwd, &target)?;
        (path != target && self.changed.contains(&target)).then_some((path, target))
    }
}

/// Whether the file `name` of the folder `cwd` is one no snapshot shows,
/// `held` telling of one inside whether any does. ⚠ Written to through a
/// link, a file changes where that leads.
pub(super) fn unseen(cwd: &Path, name: &str, held: impl Fn(&Path) -> bool) -> bool {
    let at = real(&cwd.join(name)).unwrap_or_else(|| PathBuf::from(name));
    inside(cwd, &at).is_none_or(|path| !held(&path) && cwd.join(&path).symlink_metadata().is_ok())
}

/// Whether what `calls` reported, in that order, makes the file that held
/// `was` what it holds now, `is`: each none where there is no file. ⚠ The
/// whole of it, but for what does not show: a file someone else also wrote
/// to is not told as the agent's.
fn accounts(was: Option<&str>, calls: &[&Said<'_>], is: Option<&str>) -> bool {
    let [was, is] = [was, is].map(Option::unwrap_or_default);
    // A call can say its changes as it was asked for them, and again as it
    // shows them, with tabs as spaces: any time it did may be the exact one.
    let times = calls.iter().map(|said| said.len()).max();
    (0..times.unwrap_or_default()).any(|before| {
        let then = calls
            .iter()
            .filter_map(|said| said.iter().rev().nth(before).or(said.first()));
        let edits: Vec<&Edit> = then.flatten().copied().collect();
        let reads: [Read; 2] = [str::to_owned, plain];
        reads.iter().any(|read| makes(&edits, was, is, *read))
    })
}

/// Whether `edits`, made in turn, may make `is` of `was`, each text as
/// `read` has it.
fn makes(edits: &[&Edit], was: &str, is: &str, read: Read) -> bool {
    // What it may hold by then, and whether an edit has been found in it.
    let mut may = vec![(read(was), false)];
    for edit in edits {
        let mut next: Vec<(String, bool)> = Vec::new();
        for (held, found) in may {
            let mut fits = false;
            for made in edit.made(&held, read) {
                fits = true;
                if !next.iter().any(|(known, _)| *known == made) {
                    next.push((made, true));
                }
                if next.len() >= GUESSES {
                    break;
                }
            }
            // It was not made after all, or not to this.
            if !fits {
                next.push((held, found));
            }
            if next.len() >= GUESSES {
                break;
            }
        }
        may = next;
    }
    fn whole(text: &str) -> &str {
        let text = text.strip_suffix('\n').unwrap_or(text);
        text.trim_end_matches(BLANK)
    }
    let is = read(is);
    may.iter()
        .any(|(held, found)| *found && whole(held) == whole(&is))
}

/// A turn that ended, or was cut short.
#[derive(Clone)]
pub(super) struct Step {
    /// Which of the chat's turns it is, the first being 1.
    pub(super) turn: u64,
    /// The agent that worked in it, with its model when it said.
    pub(super) by: String,
    /// What the person asked of it, and whether that was for a review: ⚠ who
    /// changed a file in one is known only of what its agent reported.
    asked: String,
    pub(super) review: bool,
    /// The snapshots before and after it: none where either is missing.
    pub(super) sides: Option<(String, String)>,
    /// What those could not hold, by the names it is kept under.
    pub(super) notes: (Option<String>, Option<String>),
    /// When it began, in milliseconds since 1970.
    began: Option<u64>,
    /// How it ended where no snapshot shows that: the later one is from when
    /// the chat next looked.
    pub(super) unfinished: Option<&'static str>,
    /// The files its agent said it changed.
    pub(super) said: Vec<String>,
    /// The files that hold what its agent said it made of them.
    pub(super) edited: BTreeSet<PathBuf>,
    /// Those of them that it renamed.
    pub(super) renamed: Vec<Renamed>,
    /// Reported paths that led to a different path in the snapshot.
    pub(super) aliases: BTreeMap<PathBuf, PathBuf>,
    /// The files that held what was older than it when it ended.
    pub(super) older: BTreeSet<PathBuf>,
    /// The files put back as they were before it.
    pub(super) back: BTreeSet<PathBuf>,
}

impl Step {
    /// Whose turn it was and what was asked, as a line names it.
    pub(super) fn name(&self) -> String {
        named(&self.by, &self.asked, self.review)
    }

    /// The snapshots either side, where the files differ between them.
    pub(super) fn changed(&self) -> Option<(&str, &str)> {
        let (before, after) = self.sides.as_ref()?;
        (before != after).then_some((before, after))
    }

    /// What it made is dated after this.
    pub(super) fn since(&self) -> Option<SystemTime> {
        dated(self.began)
    }

    /// What heads how one file changed in it.
    pub(super) fn within(&self) -> String {
        let name = self.name();
        match self.unfinished {
            Some(how) => format!("Since {name} began, which {how}, by it or outside it:"),
            None => format!("In {name}:"),
        }
    }
}

/// How a line names the turn of the agent `by` that was `asked` for that.
fn named(by: &str, asked: &str, review: bool) -> String {
    let what = if review { "review" } else { "turn" };
    format!("{}'s {what} ({})", as_name(by), quoted(asked))
}

/// What a turn that `began` then, in milliseconds since 1970, dates what it
/// makes after. ⚠ Files are dated by a clock that ticks coarsely and so is
/// behind, never ahead: rounded up, this takes nothing that was there before
/// it for its own.
fn dated(began: Option<u64>) -> Option<SystemTime> {
    let after = Duration::from_millis(began?.checked_add(1)?);
    UNIX_EPOCH.checked_add(after)
}

/// A turn begun and not ended.
#[derive(Clone)]
pub(super) struct Begun {
    pub(super) turn: u64,
    /// The agent it went to, by its id.
    pub(super) to: String,
    asked: String,
    /// Whether that is to review.
    pub(super) review: bool,
    pub(super) before: Option<String>,
    pub(super) notes: Option<String>,
    began: Option<u64>,
}

impl Begun {
    /// Whose turn it is, its agent called `by`, and what was asked.
    pub(super) fn name(&self, by: &str) -> String {
        named(by, &self.asked, self.review)
    }

    /// It as a turn that is over: its agent signed `by`, the files after it
    /// as the snapshot `after` has them.
    pub(super) fn over(self, by: &str, after: Option<String>) -> Step {
        Step {
            turn: self.turn,
            by: by.to_owned(),
            asked: self.asked,
            review: self.review,
            sides: self.before.zip(after),
            notes: (self.notes, None),
            began: self.began,
            unfinished: Some(CUT),
            said: Vec::new(),
            edited: BTreeSet::new(),
            renamed: Vec::new(),
            aliases: BTreeMap::new(),
            older: BTreeSet::new(),
            back: BTreeSet::new(),
        }
    }
}

/// Where a chat's files were last seen, by the snapshot of them then.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) enum Last {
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
    pub(super) cwd: PathBuf,
    /// The store, once a snapshot has been taken.
    pub(super) store: Option<Store>,
    /// Why the last snapshot wanted was not taken, and whether that was said.
    pub(super) missed: Option<(String, bool)>,
    /// The last snapshot taken, and what it could not hold.
    pub(super) taken: Option<(String, Notes)>,
    pub(super) last: Last,
    /// The notes on the last snapshot the record has any on, after its name.
    noted: Option<(String, String)>,
    /// How many turns the chat has begun.
    turns: u64,
    pub(super) begun: Option<Begun>,
    /// A turn that ended with no snapshot taken then, until there is one to
    /// tell what changed since it began.
    unseen: Option<Begun>,
    /// The last turn that ended, whatever it changed.
    pub(super) latest: Option<Step>,
    /// The turns that changed files, in order.
    pub(super) steps: Vec<Step>,
    /// What was put back and can be taken back: each turn, by its number,
    /// and its files; the last one the first to be taken back.
    pub(super) undone: Vec<(u64, BTreeSet<PathBuf>)>,
    /// A putting back whose end the record lacks.
    pub(super) cut: Option<Cut>,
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
        let notes = text(row, "notes").map(str::to_owned);
        if let (Some(tree), Some(notes)) = (&snapshot, &notes) {
            self.noted = Some((tree.clone(), notes.clone()));
        }
        let mut changed = false;
        let mut ended = false;
        if from_person(row) {
            self.turns += 1;
            self.begun = Some(Begun {
                turn: self.turns,
                to: text(row, "to").unwrap_or_default().to_owned(),
                asked: text(row, "text").unwrap_or_default().to_owned(),
                review: row.get("review") == Some(&Value::Bool(true)),
                before: snapshot.clone(),
                notes,
                began: row.get("began").and_then(Value::as_u64),
            });
        } else if let Some(by) = text(row, "by") {
            ended = true;
            if let Some(begun) = self.begun.take() {
                if snapshot.is_none() && begun.before.is_some() {
                    self.unseen = Some(begun.clone());
                }
                let mut step = begun.over(text(row, "signed").unwrap_or(by), snapshot.clone());
                let said = row.get("files").and_then(Value::as_array);
                let said = said.into_iter().flatten().filter_map(Value::as_str);
                step.said = said.map(str::to_owned).collect();
                step.edited = read_paths(row.get("edited"));
                step.renamed = path_pairs(row.get("renamed")).collect();
                step.aliases = path_pairs(row.get("aliases")).collect();
                step.older = read_paths(row.get("older"));
                step.notes.1 = notes;
                step.unfinished = None;
                changed = self.turned(step);
            }
        } else if let Some(by) = text(row, "unfinished") {
            if let Some((begun, how)) = self.unclosed() {
                let mut step = begun.over(by, snapshot.clone());
                step.unfinished = Some(how);
                step.older = read_paths(row.get("older"));
                step.notes.1 = notes;
                self.begun = None;
                self.unseen = None;
                self.turned(step);
            }
        } else if let Some(what) = text(row, "restoring") {
            self.cut = self.begun_to_put_back(row, what == "redo");
            return false;
        } else if let Some(turn) = row.get("undo") {
            self.put_back(turn, read_paths(row.get("paths")), false);
        } else if let Some(turn) = row.get("redo") {
            self.put_back(turn, read_paths(row.get("paths")), true);
        } else if row.get("told").is_none() || snapshot.is_none() {
            return false;
        }
        self.last = match (snapshot, std::mem::take(&mut self.last)) {
            // Begun unseen, a turn's end says nothing unless the files are as last seen.
            (Some(now), Last::Blind(seen)) if ended && now != seen => Last::Blind(seen),
            (Some(now), _) => Last::Quiet(now),
            (None, Last::Quiet(seen) | Last::Blind(seen)) => Last::Blind(seen),
            (None, Last::Never) => Last::Never,
        };
        changed
    }

    /// Keeps `step` as the last turn that ended, and as one to put back if
    /// it changed a file: whether it did. What was put back before it can no
    /// longer be taken back, the files having moved on. ⚠ A review did only
    /// where its agent said so: what else changed meanwhile is of nobody's turn.
    fn turned(&mut self, step: Step) -> bool {
        let its = !step.review || !step.edited.is_empty();
        let changed = its && step.changed().is_some();
        if changed {
            self.steps.push(step.clone());
            self.undone.clear();
        }
        self.latest = Some(step);
        changed
    }

    /// Takes in that the files `paths` of a turn were put back, or that this
    /// was taken back.
    fn put_back(&mut self, turn: &Value, paths: BTreeSet<PathBuf>, redo: bool) {
        self.cut = None;
        let turn = turn.as_u64();
        let Some(step) = self.steps.iter_mut().find(|step| Some(step.turn) == turn) else {
            // The record does not follow: nothing before here is put back.
            self.steps.clear();
            self.undone.clear();
            return;
        };
        if redo {
            step.back.retain(|path| !paths.contains(path));
            for (of, back) in &mut self.undone {
                if *of == step.turn {
                    back.retain(|path| !paths.contains(path));
                }
            }
        } else {
            step.back.extend(paths.iter().cloned());
            self.undone.push((step.turn, paths));
        }
        self.undone.retain(|(_, back)| !back.is_empty());
    }

    /// The putting back a line of the record says was begun.
    fn begun_to_put_back(&self, row: &Value, redo: bool) -> Option<Cut> {
        let wanted = read_paths(row.get("paths"));
        let turn = row.get("of").and_then(Value::as_u64)?;
        self.steps.iter().find(|step| step.turn == turn)?;
        // What each was to be is read from the snapshots when it is needed.
        let backs = wanted.into_iter().map(|path| Back {
            path,
            from: None,
            to: None,
        });
        Some(Cut {
            plan: Plan {
                redo,
                turn,
                backs: backs.collect(),
            },
            token: text(row, "token")?.to_owned(),
            was: text(row, "was")?.to_owned(),
            notes: text(row, "notes").map(str::to_owned),
        })
    }

    /// The turn that no snapshot shows the end of, though one shows the files
    /// before it: how it ended is said too.
    pub(super) fn unclosed(&self) -> Option<(Begun, &'static str)> {
        let begun = self.begun.clone().filter(|begun| begun.before.is_some());
        let unseen = || Some((self.unseen.clone()?, UNSEEN));
        begun.map(|begun| (begun, CUT)).or_else(unseen)
    }

    /// The notes kept under `name`.
    pub(super) fn notes(&self, name: Option<&String>) -> Option<Notes> {
        self.store.as_ref()?.notes(name?).ok()
    }

    /// The notes on the snapshot `tree`, where it is the last there are any on.
    pub(super) fn notes_on(&self, tree: &str) -> Option<Notes> {
        let (of, notes) = self.noted.as_ref()?;
        self.notes((of == tree).then_some(notes))
    }

    /// Whether the files have been seen: a chat reopened then says what
    /// changed in them since.
    pub(super) fn seen(&self) -> bool {
        self.last != Last::Never
    }

    /// The snapshot the files were just seen at with nothing going: none
    /// when the last one wanted was not taken.
    pub(super) fn quiet(&self) -> Option<&str> {
        match &self.last {
            Last::Quiet(seen) if self.missed.is_none() => Some(seen),
            _ => None,
        }
    }

    /// Keeps what the snapshot `tree`, when it is the last one taken, could
    /// not hold, and returns the name of that: none where it is not known.
    pub(super) fn noted(&self, tree: Option<&str>) -> Option<String> {
        let (of, notes) = self.taken.as_ref()?;
        if tree != Some(of) {
            return None;
        }
        self.store.as_ref()?.keep(notes).ok()
    }

    /// What the turn going now did to the files between when it began and
    /// the snapshot `after`, by what each call of its agent reported, in
    /// order: its changes, each time it said them, and the files it is about.
    pub(super) fn accounted<'e>(
        &self,
        calls: impl Iterator<Item = (&'e [Vec<Edit>], &'e [String])>,
        after: Option<&str>,
    ) -> Option<Account> {
        let store = self.store.as_ref()?;
        let before = self.begun.as_ref()?.before.as_ref()?;
        let changes = store.changes(before, after?).ok()?;
        let changed: BTreeSet<PathBuf> = changes.iter().map(|change| change.path.clone()).collect();
        let mut of: BTreeMap<PathBuf, Reports> = BTreeMap::new();
        let mut about: Vec<BTreeSet<PathBuf>> = Vec::new();
        for (call, (said, named)) in calls.enumerate() {
            let mut said: Vec<_> = said.iter().map(|edits| self.by_file(edits)).collect();
            // Which files it changes is what it said last.
            for (place, last) in said.pop().unwrap_or_default() {
                let before = said.iter_mut().filter_map(|of| of.remove(&place));
                let said = before.chain([last]).collect();
                of.entry(place).or_default().push((call, said));
            }
            let named = named.iter().flat_map(|name| places(&self.cwd, name));
            about.push(named.collect());
        }
        let held = if of.keys().all(|place| changed.contains(place)) {
            BTreeSet::new()
        } else {
            store.entries(before).ok()?.into_keys().collect()
        };
        let mut blobs = store.blobs();
        let mut read = |held: &Option<Held>| -> Option<Option<String>> {
            let Some((_, id)) = held else {
                return Some(None);
            };
            let mut text = Vec::new();
            blobs.copy(id, COMPARED, &mut text).ok()?;
            Some(Some(String::from_utf8(text).ok()?))
        };
        let (edited, others): (Vec<Change>, Vec<Change>) =
            changes.into_iter().partition(|change| {
                // An edit reports what a file holds, not what kind it is or who runs it.
                let kinds =
                    [&change.was, &change.is].map(|side| side.as_ref().map(|(mode, _)| mode));
                let plain = match kinds {
                    [Some(was), Some(is)] => was == is,
                    [None, Some(is)] => is & 0o170_000 == 0o100_000,
                    _ => true,
                };
                let Some(reports) = of.get(&change.path).filter(|_| plain) else {
                    return false;
                };
                let calls: Vec<&Said> = reports.iter().map(|(_, said)| said).collect();
                if change.is.is_none() && store.there(&change.path) {
                    // No snapshot covers it by now: it was reported all the same.
                    return true;
                }
                match (read(&change.was), read(&change.is)) {
                    (Some(was), Some(is)) => accounts(was.as_deref(), &calls, is.as_deref()),
                    _ => false,
                }
            });
        // Whether what was at `was` is at `is` now, but for what was said of it.
        let mut moved = |was: &Change, is: &Change| {
            let (Some((mode, old)), None, Some((now, new))) = (&was.was, &was.is, &is.is) else {
                return false;
            };
            if mode != now || mode & 0o170_000 != 0o100_000 || store.there(&was.path) {
                return false;
            }
            if old == new {
                return true;
            }
            let reports = [was, is].into_iter().filter_map(|it| of.get(&it.path));
            let calls: Vec<&Said> = reports.flatten().map(|(_, said)| said).collect();
            match (read(&was.was), read(&is.is)) {
                (Some(old), Some(new)) => accounts(old.as_deref(), &calls, new.as_deref()),
                _ => false,
            }
        };
        let renamed = others.iter().filter_map(|is| {
            let calls = of.get(&is.path)?.iter();
            let about: Vec<_> = calls.filter_map(|(call, _)| about.get(*call)).collect();
            let gone = others.iter().filter(|was| was.is.is_none());
            let mut from = gone.filter(|was| about.iter().any(|named| named.contains(&was.path)));
            let was = from.find(|was| moved(was, is))?;
            Some((was.path.clone(), is.path.clone()))
        });
        let renamed: Vec<Renamed> = renamed.collect();
        let one = |change: &Change| {
            let mut names = renamed.iter().flat_map(|(was, is)| [was, is]);
            names.any(|name| *name == change.path)
        };
        let (again, others): (Vec<Change>, Vec<Change>) = others.into_iter().partition(one);
        let edited = edited.into_iter().chain(again);
        let begun = self.begun.as_ref()?;
        let older = self.older(begun, &others);
        let notes = self.notes(begun.notes.as_ref());
        let passed = |path: &Path| notes.as_ref().is_some_and(|notes| notes.passed(path));
        let known = |change: &Change| match change.how() {
            How::Added => !passed(&change.path),
            How::Changed => true,
            How::Deleted => !store.there(&change.path),
        };
        Some(Account {
            edited: edited.map(|change| change.path).collect(),
            renamed,
            others: others.into_iter().filter(known).collect(),
            older,
            changed,
            held,
        })
    }

    /// Those of `changes`, which the turn `begun` just left, that hold what
    /// is older than it.
    pub(super) fn older(&self, begun: &Begun, changes: &[Change]) -> Vec<PathBuf> {
        let since = dated(begun.began);
        let older = |change: &&Change| {
            let store = self.store.as_ref();
            store.is_some_and(|store| store.older(change, since))
        };
        let older = changes.iter().filter(older);
        older.map(|change| change.path.clone()).collect()
    }

    /// `edits` by the files here that each may be to.
    fn by_file<'e>(&self, edits: &'e [Edit]) -> BTreeMap<PathBuf, Vec<&'e Edit>> {
        let mut of: BTreeMap<PathBuf, Vec<&Edit>> = BTreeMap::new();
        for edit in edits {
            for place in places(&self.cwd, &edit.path) {
                of.entry(place).or_default().push(edit);
            }
        }
        of
    }

    /// Keeps why no snapshot was taken, `said` or yet to be: a reason met
    /// again while it lasts is not said again.
    pub(super) fn miss(&mut self, why: &anyhow::Error, said: bool) {
        let why = printable(&format!("{why:#}"));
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

    /// Opens the store, where it is not yet: whether there is one.
    pub(super) fn open(&mut self) -> bool {
        // Tried each time: a folder can become a working tree.
        if self.store.is_none()
            && let Some((dir, environment)) = &self.kept
        {
            match Store::open(dir, &self.cwd, environment) {
                Ok(store) => self.store = Some(store),
                Err(why) => {
                    // Where the files were never seen, why is said when asked.
                    let said = !self.seen();
                    self.miss(&why, said);
                }
            }
        }
        self.store.is_some()
    }

    /// Whether what an agent named `name` may hold a secret or is one Git
    /// ignores: no other agent is told to read it.
    pub(super) fn private(&self, name: &Path) -> bool {
        // A link can be ignored independently of its target.
        meant(&self.cwd, name).any(|path| {
            let here = inside(&self.cwd, &path);
            !covered(bytes(here.as_deref().unwrap_or(&path))) || ignored(&path, self.environment())
        })
    }

    /// Those of `paths`, files here, that are [`private`](Self::private).
    pub(super) fn private_of(&self, paths: BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
        let secret = |path: &PathBuf| !covered(bytes(path));
        let (secret, others): (BTreeSet<PathBuf>, _) = paths.into_iter().partition(secret);
        let mut private = ignored_among(&self.cwd, &others, self.environment());
        private.extend(secret);
        private
    }

    /// What Git needs of the environment to honour the person's rules.
    pub(super) fn environment(&self) -> &[(&'static str, OsString)] {
        self.kept
            .as_ref()
            .map_or_default(|(_, environment)| environment.as_slice())
    }
}

/// `path` as the record keeps it: its text, or its bytes where it is none.
pub(super) fn saved(path: &Path) -> Value {
    match path.to_str() {
        Some(text) => json!(text),
        None => json!(bytes(path)),
    }
}

/// `paths` as the record keeps them: none where there are none.
pub(super) fn all_saved<'a>(paths: impl IntoIterator<Item = &'a PathBuf>) -> Option<Vec<Value>> {
    let paths: Vec<Value> = paths.into_iter().map(|path| saved(path)).collect();
    (!paths.is_empty()).then_some(paths)
}

/// The paths a line of the record keeps in `saved`.
pub(super) fn read_paths(saved: Option<&Value>) -> BTreeSet<PathBuf> {
    let rows = saved.and_then(Value::as_array).into_iter().flatten();
    rows.filter_map(read_path).collect()
}

fn path_pairs(saved: Option<&Value>) -> impl Iterator<Item = (PathBuf, PathBuf)> {
    let rows = saved.and_then(Value::as_array).into_iter().flatten();
    rows.filter_map(|row| {
        let [a, b] = row.as_array()?.as_slice() else {
            return None;
        };
        Some((read_path(a)?, read_path(b)?))
    })
}

/// The path the record keeps as `saved`: ⚠ only one inside the chat's folder.
pub(super) fn read_path(saved: &Value) -> Option<PathBuf> {
    match saved {
        Value::String(text) => path_of(text.as_bytes()),
        Value::Array(bytes) => {
            let byte = |byte: &Value| u8::try_from(byte.as_u64()?).ok();
            path_of(&bytes.iter().map(byte).collect::<Option<Vec<u8>>>()?)
        }
        _ => None,
    }
}

/// The file `name` names, from the folder `cwd`: none when it is not
/// inside it.
pub(super) fn inside(cwd: &Path, path: &Path) -> Option<PathBuf> {
    within(cwd, cwd.canonicalize().ok().as_deref(), path)
}

/// The same, for many: `whole` is the folder's path with no link in it.
pub(super) fn within(cwd: &Path, whole: Option<&Path>, path: &Path) -> Option<PathBuf> {
    let path = path
        .strip_prefix(cwd)
        .ok()
        .or_else(|| path.strip_prefix(whole?).ok())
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

/// What an agent in the folder `cwd` may mean by the file `name`: the one it
/// names, and the one a link there leads to.
fn meant(cwd: &Path, name: &Path) -> impl Iterator<Item = PathBuf> {
    let at = cwd.join(name);
    let target = real(&at).filter(|target| *target != at);
    std::iter::once(at).chain(target)
}

/// The files in the folder `cwd` that a change an agent reported of `name`
/// may be to.
pub(super) fn places(cwd: &Path, name: impl AsRef<Path>) -> BTreeSet<PathBuf> {
    meant(cwd, name.as_ref())
        .filter_map(|path| inside(cwd, &path))
        .collect()
}

/// Where `at` leads, even if the file itself is gone.
fn real(at: &Path) -> Option<PathBuf> {
    at.canonicalize().ok().or_else(|| {
        let folder = at.parent()?.canonicalize().ok()?;
        Some(folder.join(at.file_name()?))
    })
}

#[cfg(test)]
mod tests {
    use super::super::changes::shown;
    use super::super::record::with;
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const C: &str = "cccccccccccccccccccccccccccccccccccccccc";

    /// Turns by their numbers, each with files of it.
    type Turns = Vec<(u64, Vec<String>)>;

    /// The lines of a turn, the files as `before` and `after` either side.
    fn turn(before: Option<&str>, after: Option<&str>) -> [Value; 2] {
        let asked = json!({ "by": "developer", "to": "fake", "text": "ask" });
        let answered = json!({ "by": "fake", "signed": "Fake", "text": "", "files": [] });
        [
            with(asked, "snapshot", before),
            with(answered, "snapshot", after),
        ]
    }

    /// What `rows` leave of each turn that changed files, by its number: the
    /// files of it put back; and what there is to take back, in order.
    fn left(rows: &[Value]) -> (Turns, Turns) {
        let files = Files::replay(rows);
        let named = |paths: &BTreeSet<PathBuf>| paths.iter().map(|path| shown(path)).collect();
        let back = |step: &Step| (step.turn, named(&step.back));
        (
            files.steps.iter().map(back).collect(),
            files
                .undone
                .iter()
                .map(|(turn, paths)| (*turn, named(paths)))
                .collect(),
        )
    }

    fn turns(turns: &[(u64, &[&str])]) -> Turns {
        let owned = |(turn, paths): &(u64, &[&str])| {
            (*turn, paths.iter().map(|path| (*path).to_owned()).collect())
        };
        turns.iter().map(owned).collect()
    }

    /// An undo marks the files it put back in the turn it names, and a redo
    /// takes that off again, some of them or all; one that names a turn that
    /// changed nothing is a record that does not follow, as is one from
    /// before turns were numbered, and leaves nothing to put back.
    #[test]
    fn an_undo_and_a_redo_are_of_the_files_they_name_in_the_turn_they_name() {
        let mut rows = Vec::from(turn(Some(A), Some(B)));
        rows.extend(turn(Some(B), Some(B)));
        rows.extend(turn(Some(B), Some(C)));
        assert_eq!(left(&rows), (turns(&[(1, &[]), (3, &[])]), turns(&[])));
        let undo = |turn: Value, paths: &[&str]| json!({ "told": "x", "undo": turn, "paths": paths, "snapshot": B });
        let redo = |turn: u64, paths: &[&str]| json!({ "told": "x", "redo": turn, "paths": paths, "snapshot": C });

        for wrong in [
            undo(json!(2), &["a"]),
            undo(json!(A), &["a"]),
            redo(4, &["a"]),
        ] {
            let wrong = [rows.clone(), vec![wrong]].concat();
            assert_eq!(left(&wrong), (turns(&[]), turns(&[])));
        }
        rows.push(undo(json!(3), &["a", "b"]));
        let undone = (
            turns(&[(1, &[]), (3, &["a", "b"])]),
            turns(&[(3, &["a", "b"])]),
        );
        assert_eq!(left(&rows), undone);
        // One that put nothing back is nothing to take back.
        rows.push(json!({ "undo": 1, "paths": [] }));
        assert_eq!(left(&rows), undone);
        rows.push(redo(3, &["b"]));
        assert_eq!(
            left(&rows),
            (turns(&[(1, &[]), (3, &["a"])]), turns(&[(3, &["a"])]))
        );
        rows.push(undo(json!(1), &["c"]));
        rows.push(redo(3, &["a"]));
        assert_eq!(
            left(&rows),
            (turns(&[(1, &["c"]), (3, &[])]), turns(&[(1, &["c"])]))
        );
        // A turn that changes files ends what could be taken back, and one
        // that changes none does not.
        rows.extend(turn(Some(C), Some(C)));
        assert_eq!(left(&rows).1, turns(&[(1, &["c"])]));
        rows.extend(turn(Some(C), Some(A)));
        assert_eq!(
            left(&rows),
            (turns(&[(1, &["c"]), (3, &[]), (5, &[])]), turns(&[]))
        );
    }

    /// A putting back that was begun is known until the record says what it
    /// did, whatever came between.
    #[test]
    fn a_putting_back_with_no_end_is_known_to_be_cut_short() {
        let mut rows = Vec::from(turn(Some(A), Some(B)));
        let begun = |turn: u64| {
            json!({
                "restoring": "undo", "of": turn, "token": "1-2", "was": B, "paths": ["a", [0xff]],
            })
        };
        assert!(!Files::replay(&rows).cut.is_some());
        assert!(
            !Files::replay(&[rows.clone(), vec![begun(2)]].concat())
                .cut
                .is_some()
        );
        rows.push(begun(1));
        let cut = Files::replay(&rows).cut.unwrap();
        assert_eq!((cut.token.as_str(), cut.was.as_str()), ("1-2", B));
        assert_eq!((cut.plan.redo, cut.plan.turn), (false, 1));
        assert_eq!(cut.plan.backs.len(), 2);
        rows.push(json!({ "told": "x", "snapshot": C }));
        assert!(Files::replay(&rows).cut.is_some());
        rows.push(json!({ "undo": 1, "paths": [] }));
        assert!(!Files::replay(&rows).cut.is_some());
    }

    /// What a turn made is told from what was there before it by when it began,
    /// a millisecond later than was kept: the clock that dates files runs behind
    /// the one that was read, and what was made just before is not the turn's.
    #[test]
    fn a_turn_dates_what_it_made_from_after_it_began() {
        let since = |began: Option<u64>| {
            let [asked, answered] = turn(Some(A), Some(B));
            let rows = [with(asked, "began", began), answered];
            Files::replay(&rows).steps.first().unwrap().since()
        };
        let after = |millis| UNIX_EPOCH.checked_add(Duration::from_millis(millis));
        assert_eq!(since(Some(1_798_517_300_835)), after(1_798_517_300_836));
        assert_eq!(since(None), None);
        assert_eq!(since(Some(u64::MAX)), None);
    }

    /// A path is read from the record as it was written, one that is no text
    /// by its bytes, and one that leads out of the folder not at all.
    #[test]
    fn paths_are_kept_whole_and_only_inside_the_folder() {
        let names = vec![
            PathBuf::from("a b\n"),
            PathBuf::from("d/ü"),
            path_of(b"caf\xe9").unwrap(),
        ];
        let kept: Vec<Value> = names.iter().map(|path| saved(path)).collect();
        let kept = serde_json::from_str(&json!(kept).to_string()).unwrap();
        assert_eq!(read_paths(Some(&kept)), names.into_iter().collect());
        let out = json!([
            "../a",
            "/etc/passwd",
            "a/../../b",
            "",
            [46, 46],
            [300],
            7,
            null
        ]);
        assert_eq!(read_paths(Some(&out)), BTreeSet::new());
    }

    /// A turn with no snapshot on one side is not one to put back.
    #[test]
    fn a_turn_missing_a_snapshot_is_not_one_to_put_back() {
        let mut rows = Vec::from(turn(Some(A), None));
        rows.extend(turn(None, Some(B)));
        rows.extend(turn(Some(B), Some(B)));
        assert_eq!(left(&rows), (turns(&[]), turns(&[])));
        assert_eq!(Files::replay(&rows).quiet(), Some(B));
        rows.extend(turn(Some(B), Some(A)));
        rows.extend(turn(Some(A), None));
        // It is the last turn there was all the same.
        let latest = Files::replay(&rows).latest.unwrap();
        assert_eq!((latest.turn, latest.sides), (5, None));
        assert_eq!(left(&rows).0, turns(&[(4, &[])]));
        // Put back with no snapshot after, where the files are is not known.
        rows.push(json!({ "told": "x", "undo": 4, "paths": ["a"] }));
        assert_eq!(left(&rows), (turns(&[(4, &["a"])]), turns(&[(4, &["a"])])));
        assert_eq!(Files::replay(&rows).last, Last::Blind(A.to_owned()));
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
        rows.push(json!({ "agent": "fake", "text": "x", "snapshot": C }));
        let files = Files::replay(&rows);
        assert_eq!((files.quiet(), files.seen()), (Some(B), true));
        assert!(!Files::replay(&turn(None, None)).seen());

        rows.push(turn(Some(B), None)[0].clone());
        assert!(Files::replay(&rows).begun.is_some());
        rows.push(json!({ "unfinished": "Fake", "snapshot": C }));
        let files = Files::replay(&rows);
        let step = files.steps.first().unwrap();
        assert_eq!(files.steps.len(), 1);
        assert_eq!((step.turn, step.unfinished), (2, Some(CUT)));
        assert_eq!(step.changed(), Some((B, C)));
        assert!(
            files.begun.is_none() && files.latest.is_some_and(|step| step.unfinished.is_some())
        );
        assert_eq!(files.last, Last::Quiet(C.to_owned()));
    }

    fn edit(old: Option<&str>, new: &str) -> Edit {
        Edit {
            path: "a".to_owned(),
            old: old.map(str::to_owned),
            new: new.to_owned(),
        }
    }

    /// Whether `edits`, each said once by a call of its own, make `is` of `was`.
    fn held(was: Option<&str>, edits: &[Edit], is: Option<&str>) -> bool {
        let calls: Vec<Said> = edits.iter().map(|edit| vec![vec![edit]]).collect();
        accounts(was, &calls.iter().collect::<Vec<_>>(), is)
    }

    /// A change is the agent's when what it reported makes the whole of it:
    /// a piece of a file, all of it, or several in turn, wherever each was;
    /// and not when anything else in the file changed too.
    #[test]
    fn a_change_is_an_agents_when_its_reports_make_the_whole_of_it() {
        let was = Some("one\ntwo\none\n");
        // A new file, one written whole, one emptied and one deleted.
        assert!(held(None, &[edit(None, "new\n")], Some("new\n")));
        assert!(held(None, &[edit(None, "")], Some("")));
        assert!(held(was, &[edit(None, "new")], Some("new\n")));
        assert!(held(was, &[edit(was, "")], Some("")));
        assert!(held(was, &[edit(was, "")], None));
        // A piece there once, one there twice, and all of a piece.
        assert!(held(
            was,
            &[edit(Some("two\n"), "2\n")],
            Some("one\n2\none\n")
        ));
        assert!(held(was, &[edit(Some("one"), "1")], Some("one\ntwo\n1\n")));
        assert!(held(was, &[edit(Some("one"), "1")], Some("1\ntwo\n1\n")));
        // One after another, and one that was not made after all.
        let two = [edit(Some("two"), "three"), edit(Some("three\none"), "four")];
        assert!(held(was, &two, Some("one\nfour\n")));
        let missed = [edit(Some("nowhere"), "x"), edit(Some("two"), "2")];
        assert!(held(was, &missed, Some("one\n2\none\n")));

        // Somebody else wrote in it too, or made it, or all of it.
        assert!(!held(
            was,
            &[edit(Some("two"), "2")],
            Some("one\n2\none\nmine\n")
        ));
        assert!(!held(was, &[edit(Some("nowhere"), "x")], Some("one\n")));
        assert!(!held(None, &[edit(Some("nowhere"), "x")], Some("")));
        assert!(!held(was, &[], Some("one\n")));
        assert!(!held(was, &[edit(None, "new\n")], None));
        // A piece of text there everywhere is not followed without end, though
        // all of it at once is, being what an agent mostly means by it.
        let many = "x".repeat(4_000);
        let edits = vec![edit(Some("x"), "xy"); 40];
        assert!(!held(Some(&many), &edits, Some("other")));
        let every = [edit(Some("x"), "yz"), edit(Some("y"), "")];
        assert!(held(Some(&many), &every, Some(&"z".repeat(4_000))));
        let double = vec![edit(Some("x"), "xxxx"); 20];
        assert!(!held(Some("x"), &double, Some("other")));
    }

    /// An agent can say one change more than once: as it was asked for it, and
    /// again as it shows it, with tabs as spaces. Any time may be the exact one,
    /// however many changes were made before it.
    #[test]
    fn a_change_said_more_than_once_is_the_agents_by_any_of_them() {
        let asked = |line: &str| format!("\t{line}()");
        let shown = |line: &str| format!("  {line}()\n  end");
        let both = |(old, new): &(&str, &str)| {
            [
                edit(Some(&asked(old)), &asked(new)),
                edit(Some(&shown(old)), &shown(new)),
            ]
        };
        let steps = [("one", "1"), ("two", "2"), ("three", "3")];
        let again = [("1", "4"), ("2", "5"), ("3", "6")];
        let edits: Vec<[Edit; 2]> = steps.iter().chain(&again).map(both).collect();
        // The file was written whole first, which was said once.
        let written = edit(None, "f() {\n\tone()\n\ttwo()\n\tthree()\n}\n");
        let makes = |last_is_exact: bool, is: &str| {
            let mut calls: Vec<Said> = vec![vec![vec![&written]]];
            for [asked, shown] in &edits {
                let mut said: Said = vec![vec![asked], vec![shown]];
                if last_is_exact {
                    said.reverse();
                }
                calls.push(said);
            }
            accounts(None, &calls.iter().collect::<Vec<_>>(), Some(is))
        };
        let is = "f() {\n\t4()\n\t5()\n\t6()\n}\n";
        for last_is_exact in [false, true] {
            assert!(makes(last_is_exact, is));
            assert!(!makes(last_is_exact, &is.replace("f()", "g()")));
        }
    }

    /// A change said by halves, as an agent does that says it while it writes
    /// it, is told from another change: the text it puts there comes last.
    #[test]
    fn a_change_said_by_halves_is_the_beginning_of_the_whole() {
        let whole = edit(Some("one two"), "three four");
        let halves = [
            edit(None, ""),
            edit(Some("one"), ""),
            edit(Some("one two"), ""),
            edit(Some("one two"), "three"),
        ];
        for half in halves {
            assert!(half.begins(&whole), "{half:?}");
            assert!(!whole.begins(&half), "{half:?}");
        }
        let others = [
            edit(Some("one"), "three"),
            edit(None, "three"),
            edit(Some("two"), ""),
            edit(Some("one two"), "four"),
        ];
        for other in others {
            assert!(!other.begins(&whole), "{other:?}");
        }
        let (half, other) = (edit(None, ""), "b".to_owned());
        assert!(!half.begins(&Edit {
            path: other,
            ..whole
        }));
    }

    /// What does not show at the end of a line is no change of someone else's:
    /// an agent leaves it out of what it reports, or of what it writes. And a
    /// line that goes may take its end with it.
    #[test]
    fn how_a_line_ends_is_not_told_as_another_change() {
        let made = |was: &str, edit: &Edit, is: &str| {
            held(Some(was), std::slice::from_ref(edit), Some(is))
        };
        let two = edit(Some("two\nthree"), "2\n3");
        assert!(made("one\r\ntwo\r\nthree\r\n", &two, "one\r\n2\r\n3\r\n"));
        assert!(made("one\ntwo  \nthree\n", &two, "one\n2\n3\n"));
        let blank = edit(Some("two"), "2\n\t\n3 \n4 ");
        assert!(made("two\nend\n", &blank, "2\n\n3\n4\nend\n"));
        let whole = edit(None, "one\ntwo\n");
        assert!(made("two\n", &whole, "one\r\ntwo\r\n"));
        // It is a change all the same where an agent says that it made it.
        let bare = edit(Some("two  "), "two");
        assert!(made("one\ntwo  \n", &bare, "one\ntwo\n"));
        // But where a line begins, and that there is one more, do show.
        assert!(!made("one\ntwo\nthree\n", &two, "one\n 2\n3\n"));
        assert!(!made("one\ntwo\nthree\n", &two, "one\n2\n\n3\n"));

        let gone = edit(Some("\ttwo()"), "");
        let was = "\tone()\n\ttwo()\n\tthree()\n";
        assert!(made(was, &gone, "\tone()\n\tthree()\n"));
        assert!(made(was, &gone, "\tone()\n\n\tthree()\n"));
        assert!(!made(was, &gone, "\tthree()\n"));
    }

    /// A piece of text there a million times, and one as long to go in its place,
    /// do not make a text there is no room for.
    #[test]
    fn what_a_file_may_have_become_is_not_made_longer_than_is_read_of_one() {
        let long = "y".repeat(1 << 20);
        let was = "x".repeat(1 << 20);
        let made: Vec<_> = edit(Some("x"), &long).made(&was, str::to_owned).collect();
        assert_eq!(made.len(), GUESSES);
        assert!(made.iter().all(|made| made.len() < 1 << 21));
    }

    /// A file is found where a link an agent named leads, and nothing is
    /// outside the folder.
    #[cfg(unix)]
    #[test]
    fn a_reported_file_is_found_where_a_link_leads() {
        let made = std::process::Command::new("/usr/bin/mktemp")
            .args(["-d", "/tmp/telmoni-places-test-XXXXXXXX"])
            .output()
            .unwrap();
        let root = PathBuf::from(std::str::from_utf8(&made.stdout).unwrap().trim());
        let cwd = root.join("work");
        std::fs::create_dir_all(cwd.join("d")).unwrap();
        std::fs::write(cwd.join("d/a"), "a").unwrap();
        std::fs::write(root.join("out"), "out").unwrap();
        std::os::unix::fs::symlink("d/a", cwd.join("link")).unwrap();
        std::os::unix::fs::symlink("d", cwd.join("folder")).unwrap();
        std::os::unix::fs::symlink("../out", cwd.join("away")).unwrap();
        let named = |name: &str| -> Vec<String> {
            places(&cwd, name).iter().map(|path| shown(path)).collect()
        };
        assert_eq!(named("d/a"), ["d/a"]);
        assert_eq!(named(cwd.join("d/a").to_str().unwrap()), ["d/a"]);
        assert_eq!(named("link"), ["d/a", "link"]);
        assert_eq!(named("folder/gone"), ["d/gone", "folder/gone"]);
        assert_eq!(named("away"), ["away"]);
        assert_eq!(named("../out"), Vec::<String>::new());
        assert_eq!(
            named(root.join("out").to_str().unwrap()),
            Vec::<String>::new()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
