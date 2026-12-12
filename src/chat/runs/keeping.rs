//! What a run changed: shown, kept in the developer's folder on a yes, or
//! discarded.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::json;

use super::worker::made_in;
use super::{Keeping, among};
use crate::chat::changes::{drawn, most, paths, shown, some};
use crate::chat::snapshots::{Change, How, Merged, Store};
use crate::chat::testing::STOPPED;
use crate::chat::{Asked, Chat, Pending, Screen, changes, lines};
use crate::transport::{printable, printable_error};

/// The most files a run's conflicts are shown in, and the most lines of each.
const CONFLICTS: usize = 10;

const MARKED: usize = 30;

/// Deletes the folder `home`, a run's own or all of a chat's runs, with
/// what is in it; one that is not there is deleted already. ⚠ Only once no
/// agent is left that could write there: a folder an agent left closed to
/// its owner is opened first, and no link is followed.
pub(crate) fn delete(home: &Path) -> std::io::Result<()> {
    let gone = |deleted: std::io::Result<()>| match deleted {
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(()),
        deleted => deleted,
    };
    match gone(std::fs::remove_dir_all(home)) {
        Err(why) if why.kind() == std::io::ErrorKind::PermissionDenied => {
            open_up(home);
            gone(std::fs::remove_dir_all(home))
        }
        deleted => deleted,
    }
}

/// Lets their owner list, enter and change each folder under `folder`,
/// and it: what cannot be changed is left, for the deleting to name.
fn open_up(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let Ok(found) = folder.symlink_metadata() else {
            return;
        };
        // ⚠ A link is no folder here: what it names is not this run's.
        if !found.is_dir() {
            return;
        }
        let mut allowed = found.permissions();
        allowed.set_mode(allowed.mode() | 0o700);
        let _ = std::fs::set_permissions(folder, allowed);
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            open_up(&entry.path());
        }
    }
    #[cfg(not(unix))]
    let _ = folder;
}

/// The lines `change` added and removed, in brackets after a space, where
/// it is of text.
fn counted(change: &Change) -> String {
    match (change.how, change.lines) {
        (_, None) => " (not text)".to_owned(),
        (How::Added, Some((came, _))) => format!(" (+{came})"),
        (How::Changed, Some((0, 0))) => " (its permissions)".to_owned(),
        (_, Some((came, left))) => format!(" (+{came} -{left})"),
    }
}

/// What is shown of a run's work that does not go together with what the
/// files here have become: each of `files`, with both sides as the
/// snapshot `marked` marks them.
fn conflicts(
    store: &Store,
    id: usize,
    name: &str,
    marked: &str,
    files: &[PathBuf],
) -> Vec<(String, bool)> {
    let mut lines = vec![(
        format!(
            "What {name} changed does not go together with what the files here have become \
             since it began, in {}:",
            some(files.len(), "file")
        ),
        false,
    )];
    for path in files.iter().take(CONFLICTS) {
        lines.push((format!("  {}", shown(path)), false));
        let held = store.read(marked, path, changes::SHOWN).ok().flatten();
        let text = held.map(|held| String::from_utf8_lossy(&held).into_owned());
        let sides = text.as_deref().map_or_default(both_sides);
        if sides.is_empty() {
            let how = "    (one side changed it and the other deleted it, or it is not text)";
            lines.push((how.to_owned(), false));
        }
        lines.extend(sides.into_iter().map(|line| (line, false)));
    }
    lines.extend(changes::more(files.len(), CONFLICTS));
    lines.push((
        format!(
            "Nothing was changed. `yours` is the files here; /diff {id} <file> shows the run's \
             side. Change the files here, or send it back with /run {id} = <message>, then \
             /keep {id} again."
        ),
        false,
    ));
    lines
}

/// The lines of `text` that Git marked as changed two ways, from each
/// `<<<<<<<` to its `>>>>>>>`, as far as `MARKED` lines go.
fn both_sides(text: &str) -> Vec<String> {
    let mut sides = Vec::new();
    let mut inside = false;
    let mut more = 0usize;
    for line in text.lines() {
        inside |= line.starts_with("<<<<<<< ");
        if inside {
            if sides.len() < MARKED {
                sides.push(format!("    {}", lines(line)));
            } else {
                more += 1;
            }
        }
        if line.starts_with(">>>>>>> ") {
            inside = false;
        }
    }
    if more > 0 {
        sides.push(format!("    ({more} more lines marked so)"));
    }
    sides
}

impl Chat<'_> {
    /// The snapshot of run `id`'s files as they were last recorded: taken
    /// now where none was, as for a run a chat reopened finds interrupted.
    fn result_of(&mut self, id: usize) -> Result<String> {
        let run = self.a_run(id).context("no such run")?;
        if let Some(result) = &run.result {
            return Ok(result.clone());
        }
        if run.worker.is_some() {
            bail!("its files are recorded when its turn ends");
        }
        let home = self
            .place
            .runs
            .as_ref()
            .context("this chat keeps no runs")?;
        let (tree, own) = made_in(&home.join(id.to_string()));
        if !tree.is_dir() {
            bail!("its copy is gone");
        }
        self.opened()?;
        let store = self.store()?;
        let (_, within) = store.whereabouts()?;
        let view = (self.place.view)(&tree, store.dir(), &own)?;
        let files = Store::apart(store.dir(), &tree, &within, &own, view)?;
        let now = files.take(&mut || ())?;
        self.record.write(json!({ "run": id, "runResult": now }));
        if let Some(run) = among(&mut self.runs, id) {
            run.result = Some(now.clone());
        }
        Ok(now)
    }

    /// Shows what the run `rest` names has changed in its copy since it
    /// began: each file, or how the one named after it changed.
    pub(in crate::chat) fn diff(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        let (number, file) = match rest.split_once(char::is_whitespace) {
            Some((number, file)) => (number, file.trim()),
            None => (rest, ""),
        };
        if number.is_empty() {
            return screen.aside("Usage: /diff <run's number> [file]");
        }
        let Some(id) = self.named_run(screen, number)? else {
            return Ok(());
        };
        let result = match self.result_of(id) {
            Ok(result) => result,
            Err(why) => {
                return screen.aside(&format!(
                    "(run #{id} has no record of its files to show: {})",
                    printable_error(&why)
                ));
            }
        };
        let Some(run) = self.a_run(id) else {
            return Ok(());
        };
        let (name, base, busy) = (run.name(id), run.base.clone(), run.busy);
        let store = match self.opened().and_then(|()| self.store()) {
            Ok(store) => store,
            Err(why) => return changes::unread(screen, &why),
        };
        // At work again, it has changed more than its last turn's end holds.
        let so_far = if busy {
            ", as its last turn left them"
        } else {
            ""
        };
        if !file.is_empty() {
            let Some(path) = self.inside(file) else {
                return screen.aside(&format!(
                    "(`{}` is no file in this folder)",
                    printable(file)
                ));
            };
            return match drawn(store, &path, (&base, &result), false) {
                Ok(Some(drawn)) => {
                    let mut shown = vec![(format!("In the copy of {name}{so_far}:"), false)];
                    shown.extend(drawn.into_iter().map(|line| (line, false)));
                    screen.listed(&shown)
                }
                Ok(None) => {
                    screen.aside(&format!("(`{}` did not change in {name})", printable(file)))
                }
                Err(why) => changes::unread(screen, &why),
            };
        }
        let changes = match store.changes(&base, &result) {
            Ok(changes) => changes,
            Err(why) => return changes::unread(screen, &why),
        };
        if changes.is_empty() {
            return screen.aside(&format!("({name} changed no file in its copy{so_far})"));
        }
        let files = some(changes.len(), "file");
        let mut shown = vec![(
            format!("{name} changed {files} in its copy{so_far}:"),
            false,
        )];
        shown.extend(changes::rows(&changes, &BTreeSet::new()));
        shown.push((
            format!(
                "/diff {id} <file> shows how one changed; /keep {id} puts them here, asking \
                 first."
            ),
            false,
        ));
        screen.listed(&shown)
    }

    /// Shows what keeping the work of the run `rest` names would change in
    /// the files here, merged with what they have become since it began,
    /// and asks whether to. ⚠ Changes that do not go together are shown,
    /// and nothing is put in place.
    pub(in crate::chat) fn keep(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        if rest.is_empty() {
            return screen.aside("Usage: /keep <run's number>");
        }
        let Some(id) = self.named_run(screen, rest)? else {
            return Ok(());
        };
        if self.a_run(id).is_some_and(|run| run.busy) {
            return screen.aside(&format!(
                "(run #{id} is still at work: wait for it, or /stop {id})"
            ));
        }
        let Some(now) = self.look(screen)? else {
            return self.no_snapshot(screen);
        };
        let result = match self.result_of(id) {
            Ok(result) => result,
            Err(why) => {
                return screen.aside(&format!(
                    "(run #{id} has no record of its files to keep: {})",
                    printable_error(&why)
                ));
            }
        };
        let Some(run) = self.a_run(id) else {
            return Ok(());
        };
        let (name, base) = (run.name(id), run.base.clone());
        if result == base {
            return screen.aside(&format!(
                "({name} changed no file in its copy: nothing to keep)"
            ));
        }
        let store = match self.store() {
            Ok(store) => store,
            Err(why) => return changes::unread(screen, &why),
        };
        let merged = store.merged(&base, &now, &result, &format!("run-{id}"));
        let merged = match merged {
            Ok(Merged::Clean(merged)) => merged,
            Ok(Merged::Conflicts(marked, files)) => {
                let shown = conflicts(store, id, &name, &marked, &files);
                return screen.listed(&shown);
            }
            Err(why) => return changes::unread(screen, &why),
        };
        let read = store.changes(&now, &merged).and_then(|changes| {
            let refused = store.refused(&now, paths(&changes))?;
            Ok((changes, refused))
        });
        let (changes, refused) = match read {
            Ok(read) => read,
            Err(why) => return changes::unread(screen, &why),
        };
        if changes.is_empty() {
            return screen.aside(&format!(
                "(what {name} changed is in the files here already: nothing to keep)"
            ));
        }
        let mut lines = vec![(format!("To keep what {name} changed:"), false)];
        for change in changes.iter().take(changes::LISTED) {
            let what = match (refused.get(&change.path), change.how) {
                (Some(why), _) => format!("stays as it is: {}", printable(why)),
                (None, How::Added) => format!("is added{}", counted(change)),
                (None, How::Deleted) => "is deleted".to_owned(),
                (None, How::Changed) => format!("is changed{}", counted(change)),
            };
            lines.push((format!("  {}  {what}", shown(&change.path)), false));
        }
        lines.extend(changes::more(changes.len(), changes::LISTED));
        if now != base {
            let since = "The files here have changed since it began: its changes are merged \
                         with them.";
            lines.push((since.to_owned(), false));
        }
        screen.listed(&lines)?;
        let paths = changes::unrefused(changes, &refused);
        let Some(these) = changes::these_files(paths.len()) else {
            return screen.aside("(no file would change: nothing to keep)");
        };
        screen.aside(&format!(
            "? Keep {these}? yes changes them here; no leaves every file as it is"
        ))?;
        self.pending = Some(Pending::now(Asked::Keep(Keeping {
            run: id,
            merged,
            shown: now,
            paths,
        })));
        Ok(())
    }

    /// Puts a run's work in the files, the person having said yes, if they
    /// are still as they were shown. ⚠ They are snapshotted first, so
    /// `/undo` takes it back, and each agent is told with what it missed.
    pub(in crate::chat) fn keep_put(
        &mut self,
        screen: &mut Screen<'_, '_>,
        plan: Keeping,
    ) -> Result<()> {
        let id = plan.run;
        let Some(was) = self.look(screen)? else {
            let why = self.files.why();
            return screen.note(&format!(
                "(nothing was kept: no snapshot of the files could be taken first: {why})"
            ));
        };
        let run = self.a_run(id).filter(|run| !run.discarded);
        let (Some(run), Ok(store), true) = (run, self.store(), was == plan.shown) else {
            return screen
                .note("(nothing was kept: the files changed after you were shown what would be)");
        };
        let (name, by, task) = (run.name(id), run.by().to_owned(), run.task.clone());
        let left = match store.put_back(&plan.merged, &was, &plan.paths) {
            Ok(left) => left,
            Err(why) => {
                return screen.note(&format!("(nothing was kept: {})", printable_error(&why)));
            }
        };
        let now = self.snapshot(screen)?;
        let (kept, not) = changes::sorted(&plan.paths, &left);
        if kept.is_empty() {
            return screen.note(&format!("(no file was kept: {})", most(&not)));
        }
        let files = some(kept.len(), "file");
        let mut line = format!(
            "The developer kept the work of {name} in the files here, changing {files}: {}",
            most(&kept)
        );
        if !not.is_empty() {
            line.push_str(&format!("; not kept: {}", most(&not)));
        }
        let row = json!({ "keep": id, "signed": by, "asked": task, "was": was });
        let row = changes::with(row, "snapshot", now.as_deref());
        self.tell(screen, line, row)?;
        if let Some(run) = among(&mut self.runs, id) {
            run.kept = true;
        }
        self.after(screen, now.as_deref(), Some("/undo"))?;
        self.eval_kept(screen, id)
    }

    /// Asks whether to delete the copy of the run `rest` names.
    pub(in crate::chat) fn discard(
        &mut self,
        screen: &mut Screen<'_, '_>,
        rest: &str,
    ) -> Result<()> {
        if rest.is_empty() {
            return screen.aside("Usage: /discard <run's number>");
        }
        let Some(id) = self.named_run(screen, rest)? else {
            return Ok(());
        };
        let Some(run) = self.a_run(id) else {
            return Ok(());
        };
        let first = match (run.busy, run.worker.is_some()) {
            (true, _) => "stops it, then ",
            (false, true) => "ends its agent, then ",
            (false, false) => "",
        };
        let kept = if run.kept {
            "what was kept of it here stays"
        } else {
            "nothing of it was kept here"
        };
        screen.aside(&format!(
            "? Discard {}? yes {first}deletes its copy ({kept}); no leaves it",
            run.name(id)
        ))?;
        self.pending = Some(Pending::now(Asked::Discard(vec![id])));
        Ok(())
    }

    /// Deletes the copy of run `id`, the person having said yes: its agent
    /// is stopped first, if it has one.
    pub(in crate::chat) fn discarded(
        &mut self,
        screen: &mut Screen<'_, '_>,
        id: usize,
    ) -> Result<()> {
        let Some(home) = self
            .place
            .runs
            .as_ref()
            .map(|runs| runs.join(id.to_string()))
        else {
            return Ok(());
        };
        let Some(run) = among(&mut self.runs, id) else {
            return Ok(());
        };
        // ⚠ Its agent and all it started have ended before a file goes, and
        // its tests with what they started.
        drop(run.worker.take());
        drop(run.testing.take());
        if std::mem::take(&mut run.busy) {
            run.state = STOPPED.to_owned();
            run.began = None;
        }
        self.asks.retain(|(asking, _)| *asking != id);
        if let Err(why) = delete(&home) {
            return screen.note(&format!(
                "(run #{id} is stopped, but its copy could not be deleted: {}; it is in {})",
                printable(&why.to_string()),
                shown(&home)
            ));
        }
        if let Some(run) = among(&mut self.runs, id) {
            run.discarded = true;
        }
        self.record.write(json!({ "discard": id }));
        screen.note(&format!("(run #{id} discarded: its copy is deleted)"))?;
        self.eval_discarded(screen, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_marked_as_changed_two_ways_are_shown_and_no_others() {
        let text = "a\n<<<<<<< yours\none\n=======\nuno\n>>>>>>> run-2\nb\n<<<<<<< yours\nx\n";
        assert_eq!(
            both_sides(text),
            [
                "    <<<<<<< yours",
                "    one",
                "    =======",
                "    uno",
                "    >>>>>>> run-2",
                "    <<<<<<< yours",
                "    x",
            ]
        );
        assert!(both_sides("a\nb\n").is_empty());
        let long = format!("<<<<<<< yours\n{}>>>>>>> run-1\n", "l\n".repeat(40));
        let shown = both_sides(&long);
        assert_eq!(shown.len(), MARKED + 1);
        assert_eq!(shown.last().unwrap(), "    (12 more lines marked so)");
    }
}
