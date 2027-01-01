//! Snapshots of the working files a chat's agents change, kept in a store of
//! the chat's own: what a turn changed is the difference of two, and a file
//! can be put back as one has it. ⚠ The developer's repository is only
//! read: nothing here writes its index, its branches or its objects.

pub mod git;
pub mod restore;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs::Metadata;
use std::io::{BufRead as _, BufReader, Read as _, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use git::{GIT, covered, joined, names, outside, reading, repository, run, told, unsure};
use restore::{above, gone, opens, own};

use crate::keeper::own_group;
use crate::text::printable;

/// A store reads every file as its bytes, and shows text as text, whatever
/// the folder's own attributes say of either.
const AS_BYTES: &str = "* -text -eol -filter -ident -working-tree-encoding !diff\n";

/// The most a snapshot covers, in bytes of files: a folder with more is not
/// recorded, since every chat would copy it, and its first turn would wait.
const LARGEST: u64 = 1 << 28;

/// A first snapshot of more than this, in bytes of files, is said to be
/// coming: it copies every one, and a turn waits for it.
const SLOW: u64 = 1 << 25;

/// How often Git is asked to keep the files, and how long is waited between:
/// a file cut short while it reads that can stop it.
const TRIES: usize = 3;
const PAUSE: Duration = Duration::from_millis(30);

/// The mode a snapshot gives a link.
const LINK: u32 = 0o120_000;

/// Why a file is left that no snapshot holds as it is now.
const UNKEPT: &str = "no snapshot holds what is there now";
const NOT_WHOLE: &str = "its snapshot is no longer whole";

/// What a snapshot holds of a file: its mode, and the name of its content.
pub type Held = (u32, String);

/// How a later snapshot has a file an earlier one had otherwise.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum How {
    Added,
    Changed,
    Deleted,
}

/// One file that differs between two snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The file, from the chat's folder.
    pub path: PathBuf,
    /// What each snapshot holds of it: nothing where it has no such file.
    pub was: Option<Held>,
    pub is: Option<Held>,
    /// The lines added and removed; none for a file that is not text.
    pub lines: Option<(u64, u64)>,
}

/// What a snapshot cannot hold: the files and folders there that it passes
/// over, and who may open a file or a folder that is not as open as most.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notes {
    passed: BTreeSet<PathBuf>,
    opens: BTreeMap<PathBuf, u32>,
}

/// What is found of the folders here while a snapshot is taken: whether each
/// is one of the chat's, and who may open those that are not as open as most.
#[derive(Default)]
struct Folders {
    real: HashMap<PathBuf, bool>,
    opens: BTreeMap<PathBuf, u32>,
}

/// A chat's snapshots: a bare Git store of the files under its folder that
/// Git lists there, tracked or not ignored.
#[derive(Debug)]
pub struct Store {
    dir: PathBuf,
    cwd: PathBuf,
    /// The folder the store is kept in, from the chat's folder, when it is
    /// inside it: no snapshot covers the chats' own records and stores.
    own: Option<PathBuf>,
    /// What Git needs of the environment to honour the person's ignore rules.
    environment: Vec<(&'static str, OsString)>,
}

/// Git telling what a store holds, for as long as it is asked.
pub struct Blobs<'a> {
    store: &'a Store,
    git: Option<(Child, ChildStdin, BufReader<ChildStdout>)>,
}

impl Change {
    pub fn how(&self) -> How {
        match (&self.was, &self.is) {
            (None, _) => How::Added,
            (_, None) => How::Deleted,
            _ => How::Changed,
        }
    }

    /// Whether the file holds what it held, and only its mode changed.
    pub fn mode_alone(&self) -> bool {
        matches!((&self.was, &self.is), (Some((_, was)), Some((_, is))) if was == is)
    }

    /// Whether it is a link now, where it is one or was, and not both.
    pub fn link(&self) -> Option<bool> {
        let link = |side: &Option<Held>| side.as_ref().map(|(mode, _)| *mode == LINK);
        let (was, is) = (link(&self.was)?, link(&self.is)?);
        (was != is).then_some(is)
    }
}

impl Notes {
    /// Whether something may have been at `path` though the snapshot has no
    /// such file: it was passed over, or is in a folder that was.
    pub fn passed(&self, path: &Path) -> bool {
        path.ancestors().any(|above| self.passed.contains(above))
    }
}

impl Store {
    /// Opens the store in `dir`, made if it is not there, for the files
    /// under `cwd`: an error when `cwd` is in no Git working tree.
    pub fn open(dir: &Path, cwd: &Path, environment: &[(&'static str, OsString)]) -> Result<Self> {
        let mut store = Self {
            dir: dir.to_owned(),
            cwd: cwd.to_owned(),
            own: None,
            environment: environment.to_vec(),
        };
        let inside = run(
            store.theirs().args(["rev-parse", "--is-inside-work-tree"]),
            None,
        );
        let inside = match inside {
            Err(why) if outside(&why) => Vec::new(),
            Err(why) => return Err(why),
            Ok(inside) => inside,
        };
        if inside.trim_ascii() != b"true" {
            bail!("this folder is not in a Git working tree");
        }
        if !dir.join("HEAD").is_file() {
            crate::private_dir(&dir.join("info"))?;
            // Written first: a store that Git has made always has it.
            std::fs::write(dir.join("info").join("attributes"), AS_BYTES)?;
            let mut init = store.git();
            init.args(["init", "--quiet", "--bare", "--template="]);
            run(init.arg(dir), None)?;
        }
        store.own = own(dir, cwd);
        Ok(store)
    }

    /// Whether no snapshot has been taken yet: the first copies every file.
    fn empty(&self) -> bool {
        !self.dir.join("index").exists()
    }

    /// Git, told nothing of the person's settings.
    fn git(&self) -> Command {
        let mut git = Command::new(GIT);
        git.current_dir(&self.cwd)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::null());
        own_group(&mut git);
        git
    }

    /// Git on the store, the chat's folder its working tree.
    fn ours(&self) -> Command {
        let mut git = self.git();
        git.arg("--git-dir")
            .arg(&self.dir)
            .arg("--work-tree")
            .arg(&self.cwd);
        git
    }

    /// Git on the developer's repository, to read it.
    fn theirs(&self) -> Command {
        reading(&self.cwd, &self.environment)
    }

    /// Records the files as they are now: the snapshot's name, and what it
    /// cannot hold of them. `wait` is called first when it will take a while.
    pub fn take(&self, wait: &mut dyn FnMut()) -> Result<(String, Notes)> {
        self.unlock();
        self.sure()?;
        let listed = self.listed()?;
        let held = run(self.ours().args(["ls-files", "-z"]), None)?;
        let mut folders = Folders::default();
        let mut there: BTreeSet<&[u8]> = BTreeSet::new();
        let mut notes = Notes::default();
        let mut size = 0u64;
        for name in names(&listed).filter(|name| covered(name)) {
            let Some(path) = path_of(name) else {
                continue;
            };
            let own = self.own.as_ref().is_some_and(|own| path.starts_with(own));
            if own || there.contains(name) {
                continue;
            }
            if let Some(found) = self.found(&path, &mut folders) {
                size = size.saturating_add(found.len());
                there.insert(name);
                if let Some(opens) = closed(&found) {
                    notes.opens.insert(path, opens);
                }
            } else if self.hidden(&path, &mut folders) {
                notes.passed.insert(path);
            }
        }
        notes.opens.append(&mut folders.opens);
        if size > LARGEST {
            bail!(
                "the files here are more than {} MiB together",
                LARGEST >> 20
            );
        }
        if size > SLOW && self.empty() {
            wait();
        }
        // What is gone leaves first: a folder can stand where a file did.
        let gone = joined(names(&held).filter(|name| !there.contains(name)));
        if !gone.is_empty() {
            run(
                self.ours()
                    .args(["update-index", "--force-remove", "-z", "--stdin"]),
                Some(&gone),
            )?;
        }
        let there = joined(there.iter().copied());
        let mut again = 1..TRIES;
        // `--remove` is for a file deleted since it was listed.
        while let Err(why) = run(
            self.ours()
                .args(["update-index", "--add", "--remove", "-z", "--stdin"]),
            Some(&there),
        ) {
            if again.next().is_none() {
                return Err(why);
            }
            std::thread::sleep(PAUSE);
            self.unlock();
        }
        let tree = run(self.ours().arg("write-tree"), None)?;
        let tree = String::from_utf8_lossy(tree.trim_ascii()).into_owned();
        named(&tree)?;
        Ok((tree, notes))
    }

    /// Clears a lock Git left in the store. A chat's store has one user, which
    /// asks one thing of it at a time: whoever took it was stopped.
    fn unlock(&self) {
        let _ = std::fs::remove_file(self.dir.join("index.lock"));
    }

    /// Checks that Git knows what it is to ignore here: ⚠ a snapshot copies
    /// every file that it does not.
    fn sure(&self) -> Result<()> {
        let folders = unsure(&self.cwd, &self.environment)?;
        if folders.is_empty() {
            return Ok(());
        }
        let cwd = self.cwd.canonicalize()?;
        let here = |of: &&PathBuf| of.starts_with(&cwd) || cwd.starts_with(of);
        let Some(of) = folders.iter().find(here) else {
            return Ok(());
        };
        let rules = of.strip_prefix(&cwd).unwrap_or(of).join(".gitignore");
        bail!(
            "{} is not in this clone yet, so what it has Git ignore is not known: `git status` \
             fetches it",
            printable(&rules.to_string_lossy())
        );
    }

    /// The files a snapshot may hold, each name ended with a zero byte:
    /// those Git lists in the folder, tracked or not ignored.
    fn listed(&self) -> Result<Vec<u8>> {
        run(
            self.theirs().args([
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "--deduplicate",
                "-z",
                "--",
                ".",
            ]),
            None,
        )
    }

    /// What is at `path` when a snapshot covers it: a file or a link, in
    /// folders that are the chat's. ⚠ Never one reached through a link or
    /// in a repository of its own, which the chat's folder does not hold.
    fn found(&self, path: &Path, folders: &mut Folders) -> Option<Metadata> {
        if let Some(folder) = above(path)
            && !self.real(folder, folders)
        {
            return None;
        }
        let found = self.cwd.join(path).symlink_metadata().ok()?;
        (found.is_file() || found.is_symlink()).then_some(found)
    }

    /// Whether something is at `path`, which no snapshot covers, that would
    /// be new to one if it were covered later: a file behind what is no
    /// folder of the chat's, or a repository.
    fn hidden(&self, path: &Path, folders: &mut Folders) -> bool {
        let at = self.cwd.join(path);
        match at.symlink_metadata() {
            Ok(found) if found.is_dir() => repository(&at),
            Ok(_) => above(path).is_some_and(|folder| !self.real(folder, folders)),
            Err(why) => !gone(&why),
        }
    }

    /// Whether `folder` is one of the chat's: a folder, no link to one, and
    /// no repository of its own, and so is each above it.
    fn real(&self, folder: &Path, folders: &mut Folders) -> bool {
        if let Some(real) = folders.real.get(folder) {
            return *real;
        }
        let at = self.cwd.join(folder);
        let found = above(folder)
            .is_none_or(|above| self.real(above, folders))
            .then(|| at.symlink_metadata().ok())
            .flatten()
            .filter(|found| found.is_dir() && !repository(&at));
        if let Some(opens) = found.as_ref().and_then(closed) {
            folders.opens.insert(folder.to_owned(), opens);
        }
        folders.real.insert(folder.to_owned(), found.is_some());
        found.is_some()
    }

    /// Keeps `notes` in the store, with what Git ignores in the folder now,
    /// and returns the name they are read back under.
    pub fn keep(&self, notes: &Notes) -> Result<String> {
        let (ignored, warned) = told(
            self.theirs().args([
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
                "-z",
                "--",
                ".",
            ]),
            None,
        )?;
        let mut kept = Vec::new();
        let mut keep = |head: &[u8], name: &[u8]| {
            kept.extend_from_slice(head);
            kept.extend_from_slice(name);
            kept.push(0);
        };
        let mut ignored = names(&ignored).peekable();
        while let Some(name) = ignored.next() {
            // A folder told with the files in it is no ignored one: a file
            // new to it is a new file.
            let told = name.ends_with(b"/")
                && ignored
                    .peek()
                    .is_some_and(|inside| inside.starts_with(name));
            if !told && covered(name) {
                keep(b"-", name);
            }
        }
        // Git passes over a folder it cannot look into, and only warns.
        let closed = if warned.is_empty() {
            BTreeSet::new()
        } else {
            self.closed()
        };
        for path in notes.passed.union(&closed) {
            keep(b"-", bytes(path));
        }
        for (path, opens) in &notes.opens {
            keep(format!("{opens:o}:").as_bytes(), bytes(path));
        }
        let name = run(
            self.ours().args(["hash-object", "-w", "--stdin"]),
            Some(&kept),
        )?;
        let name = String::from_utf8_lossy(name.trim_ascii()).into_owned();
        named(&name)?;
        Ok(name)
    }

    /// The folders here that cannot be looked into, outside every
    /// repository inside.
    fn closed(&self) -> BTreeSet<PathBuf> {
        let mut closed = BTreeSet::new();
        let mut folders = vec![PathBuf::new()];
        while let Some(folder) = folders.pop() {
            let at = self.cwd.join(&folder);
            let entries = std::fs::read_dir(&at)
                .and_then(|inside| inside.collect::<std::io::Result<Vec<_>>>());
            let Ok(entries) = entries else {
                closed.insert(folder);
                continue;
            };
            for entry in entries {
                let path = folder.join(entry.file_name());
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => {
                        if entry.file_name() != ".git" && !repository(&self.cwd.join(&path)) {
                            folders.push(path);
                        }
                    }
                    Ok(_) => {}
                    Err(_) => {
                        closed.insert(path);
                    }
                }
            }
        }
        closed
    }

    /// The notes kept under `name`.
    pub fn notes(&self, name: &str) -> Result<Notes> {
        let mut kept = Vec::new();
        self.blobs().copy(name, u64::MAX, &mut kept)?;
        let mut notes = Notes::default();
        for row in names(&kept) {
            if let Some(name) = row.strip_prefix(b"-") {
                // The folder itself has no name, or Git's for it: nothing in
                // it is known.
                notes.passed.extend(match name {
                    b"" | b"./" => Some(PathBuf::new()),
                    _ => path_of(name),
                });
                continue;
            }
            let mut halves = row.splitn(2, |byte| *byte == b':');
            let opens = halves
                .next()
                .and_then(|opens| std::str::from_utf8(opens).ok())
                .and_then(|opens| u32::from_str_radix(opens, 8).ok());
            if let (Some(opens), Some(path)) = (opens, halves.next().and_then(path_of)) {
                notes.opens.insert(path, opens);
            }
        }
        Ok(notes)
    }

    /// The files that differ between the snapshots `from` and `to`, in the
    /// order of their paths.
    pub fn changes(&self, from: &str, to: &str) -> Result<Vec<Change>> {
        named(from)?;
        named(to)?;
        let told = run(
            self.ours().args([
                "diff-tree",
                "-r",
                "--no-renames",
                "--raw",
                "--numstat",
                "-z",
                from,
                to,
            ]),
            None,
        )?;
        let mut changes: BTreeMap<PathBuf, Change> = BTreeMap::new();
        let mut rows = names(&told);
        while let Some(row) = rows.next() {
            // First each file as `:<mode> <mode> <name> <name> <how>`, then its path.
            if let Some(sides) = row.strip_prefix(b":") {
                let sides = std::str::from_utf8(sides).unwrap_or_default();
                let sides: Vec<&str> = sides.split(' ').collect();
                let (Some(path), [was, is, from, to, _]) =
                    (rows.next().and_then(path_of), sides.as_slice())
                else {
                    continue;
                };
                let change = Change {
                    path: path.clone(),
                    was: held(was, from),
                    is: held(is, to),
                    lines: None,
                };
                changes.insert(path, change);
                continue;
            }
            // Then each as `added<TAB>removed<TAB>path`, a `-` for what is not text.
            let mut fields = row.splitn(3, |byte| *byte == b'\t');
            let mut number = || {
                std::str::from_utf8(fields.next()?)
                    .ok()?
                    .parse::<u64>()
                    .ok()
            };
            let lines = (number(), number());
            if let (Some(added), Some(removed)) = lines
                && let Some(change) = fields
                    .next()
                    .and_then(path_of)
                    .and_then(|path| changes.get_mut(&path))
            {
                change.lines = Some((added, removed));
            }
        }
        Ok(changes.into_values().collect())
    }

    /// The files the snapshot `tree` holds: each one's mode, and the name of
    /// what it held.
    pub fn entries(&self, tree: &str) -> Result<BTreeMap<PathBuf, Held>> {
        named(tree)?;
        let listed = run(self.ours().args(["ls-tree", "-r", "-z", tree]), None)?;
        let mut entries = BTreeMap::new();
        // Each is `<mode> <kind> <name><TAB><path>`.
        for row in names(&listed) {
            let mut halves = row.splitn(2, |byte| *byte == b'\t');
            let head = halves
                .next()
                .and_then(|head| std::str::from_utf8(head).ok());
            let path = halves.next().and_then(path_of);
            let mut fields = head.unwrap_or_default().split(' ');
            if let (Some(mode), Some("blob"), Some(id), Some(path)) =
                (fields.next(), fields.next(), fields.next(), path)
                && let Some(held) = held(mode, id)
            {
                entries.insert(path, held);
            }
        }
        Ok(entries)
    }

    /// Which of `paths` are there now though the snapshot `kept`, just
    /// taken, has no such file: no snapshot covers what they hold, which is
    /// not their being deleted.
    pub fn unkept<'a>(
        &self,
        kept: &str,
        paths: impl Iterator<Item = &'a Path>,
    ) -> Result<BTreeSet<PathBuf>> {
        let kept = self.entries(kept)?;
        Ok(paths
            .filter(|path| !kept.contains_key(*path) && self.there(path))
            .map(Path::to_owned)
            .collect())
    }

    /// Whether anything but a folder is at `path`, or may be: ⚠ what a link
    /// on the way there leads to is somewhere else.
    pub fn there(&self, path: &Path) -> bool {
        let folders = path.ancestors().skip(1);
        let mut folders = folders.filter(|folder| !folder.as_os_str().is_empty());
        if folders.any(|folder| self.cwd.join(folder).is_symlink()) {
            return false;
        }
        match self.cwd.join(path).symlink_metadata() {
            Ok(found) => !found.is_dir(),
            Err(why) => !gone(&why),
        }
    }

    /// Whether what `change` left in its place, just now, was there before
    /// `since`, wherever that was: made before it, where the file is new to
    /// its place, or last written before it. ⚠ So it is taken to be where
    /// nothing says when.
    pub fn older(&self, change: &Change, since: Option<SystemTime>) -> bool {
        if change.is.is_none() || change.mode_alone() {
            return false;
        }
        let (Ok(found), Some(since)) = (self.cwd.join(&change.path).symlink_metadata(), since)
        else {
            return true;
        };
        // Not every file system knows when a file was made; and one moved here
        // from another is new, and as it was last written there.
        let made = found.created().ok().filter(|_| change.was.is_none());
        let written = found.modified().ok();
        written.is_none() || made.into_iter().chain(written).any(|at| at < since)
    }

    /// What the store holds, to be read a piece at a time.
    pub fn blobs(&self) -> Blobs<'_> {
        Blobs {
            store: self,
            git: None,
        }
    }
}

impl Blobs<'_> {
    /// Writes what the store holds under `id` to `to`: an error for more
    /// than `most` bytes, and for what is no longer there whole.
    pub fn copy(&mut self, id: &str, most: u64, to: &mut dyn Write) -> Result<()> {
        named(id)?;
        let copied = self.copied(id, most, to);
        if copied.is_err() {
            // What it would say next is the rest of this one.
            self.stop();
        }
        copied
    }

    fn copied(&mut self, id: &str, most: u64, to: &mut dyn Write) -> Result<()> {
        if self.git.is_none() {
            let mut git = self.store.ours();
            git.args(["cat-file", "--batch"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let mut child = git.spawn().with_context(|| format!("starting {GIT}"))?;
            let (asked, told) = (child.stdin.take(), child.stdout.take());
            self.git = asked
                .zip(told)
                .map(|(asked, told)| (child, asked, BufReader::new(told)));
        }
        let Some((_, asked, told)) = self.git.as_mut() else {
            bail!(NOT_WHOLE);
        };
        let mut head = Vec::new();
        if writeln!(asked, "{id}")
            .and_then(|()| asked.flush())
            .is_err()
            || told.read_until(b'\n', &mut head).is_err()
        {
            bail!(NOT_WHOLE);
        }
        // `<name> blob <size>`, then the bytes and a line's end.
        let size = std::str::from_utf8(&head)
            .ok()
            .and_then(|head| head.trim_end().strip_prefix(id)?.strip_prefix(" blob "))
            .and_then(|size| size.parse::<u64>().ok());
        let Some(size) = size else {
            bail!(NOT_WHOLE);
        };
        if size > most {
            bail!("it is too long to show here");
        }
        let copied = std::io::copy(&mut told.by_ref().take(size), to)?;
        if copied != size || told.read_exact(&mut [0]).is_err() {
            bail!(NOT_WHOLE);
        }
        Ok(())
    }

    fn stop(&mut self) {
        if let Some((mut child, asked, told)) = self.git.take() {
            drop((asked, told));
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Blobs<'_> {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What a file is held as, by the `mode` and the name `id` Git gives:
/// nothing where the mode says there is none.
fn held(mode: &str, id: &str) -> Option<Held> {
    let mode = u32::from_str_radix(mode, 8).ok()?;
    (mode != 0).then(|| (mode, id.to_owned()))
}

/// The path Git's `name` is, when it stays inside the folder it is from.
pub fn path_of(name: &[u8]) -> Option<PathBuf> {
    let path = path(name);
    (within(&path) && !name.is_empty()).then_some(path)
}

/// The path Git's `name` is, wherever it leads.
#[cfg(unix)]
fn path(name: &[u8]) -> PathBuf {
    <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(name).into()
}

#[cfg(not(unix))]
fn path(name: &[u8]) -> PathBuf {
    String::from_utf8_lossy(name).into_owned().into()
}

/// Whether `path` stays inside the folder it is from.
fn within(path: &Path) -> bool {
    path.components()
        .all(|part| matches!(part, Component::Normal(_)))
}

/// `path` as Git names it.
pub fn bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_encoded_bytes()
}

/// Checks that `tree` is a snapshot's name and nothing else: it is given to
/// Git as an argument, and a record on disk is where it is kept.
fn named(tree: &str) -> Result<()> {
    let hex = tree.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !hex || !matches!(tree.len(), 40 | 64) {
        bail!("`{}` names no snapshot", printable(tree));
    }
    Ok(())
}

/// Whether a file can be run, as Git tells.
fn runs(found: &Metadata) -> bool {
    opens(found).is_some_and(|opens| opens & 0o100 != 0)
}

/// Who may open the file or folder, where it is not as open as most are: to
/// be read by everyone, and written by its owner.
fn closed(found: &Metadata) -> Option<u32> {
    let most = if found.is_dir() { 0o755 } else { 0o644 };
    opens(found).filter(|opens| !found.is_symlink() && opens & most != most)
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::restore::BESIDE;
    use super::*;

    /// A folder of a test's own, with a checkout in it and a home for the
    /// person's Git settings, deleted when the test ends.
    pub(super) struct World(pub(super) PathBuf);

    impl Drop for World {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl World {
        pub(super) fn new() -> Self {
            let made = Command::new("/usr/bin/mktemp")
                .args(["-d", "/tmp/telmoni-snapshot-test-XXXXXXXX"])
                .output()
                .unwrap();
            assert!(made.status.success());
            let world = Self(PathBuf::from(
                std::str::from_utf8(&made.stdout).unwrap().trim(),
            ));
            std::fs::create_dir(world.0.join("home")).unwrap();
            std::fs::create_dir(world.work()).unwrap();
            world.git(&["init", "--quiet", "--initial-branch=main"]);
            world
        }

        pub(super) fn work(&self) -> PathBuf {
            self.0.join("work")
        }

        pub(super) fn environment(&self) -> Vec<(&'static str, OsString)> {
            vec![
                ("HOME", self.0.join("home").into_os_string()),
                ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ]
        }

        /// The person's own Git in the checkout, and what it printed.
        pub(super) fn git(&self, args: &[&str]) -> String {
            self.git_in(&self.work(), args)
        }

        /// The same in `dir`, another checkout of the person's.
        pub(super) fn git_in(&self, dir: &Path, args: &[&str]) -> String {
            let done = Command::new(GIT)
                .args([
                    "-c",
                    "user.name=Dev",
                    "-c",
                    "user.email=dev@example.invalid",
                    // Git tidies a repository in the background after a
                    // commit, taking a lock file: never the CLI's doing.
                    "-c",
                    "maintenance.auto=false",
                    "-c",
                    "gc.auto=0",
                ])
                .args(args)
                .current_dir(dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .envs(self.environment())
                .output()
                .unwrap();
            assert!(
                done.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&done.stderr)
            );
            String::from_utf8_lossy(&done.stdout).into_owned()
        }

        pub(super) fn store(&self) -> Store {
            Store::open(&self.0.join("store"), &self.work(), &self.environment()).unwrap()
        }

        pub(super) fn write(&self, path: &str, held: &[u8]) {
            let path = self.work().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, held).unwrap();
        }

        pub(super) fn read(&self, path: &str) -> Vec<u8> {
            std::fs::read(self.work().join(path)).unwrap()
        }

        pub(super) fn mode(&self, path: &str) -> u32 {
            let found = self.work().join(path).symlink_metadata().unwrap();
            found.permissions().mode() & 0o777
        }

        pub(super) fn chmod(&self, path: &str, mode: u32) {
            let path = self.work().join(path);
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
    }

    /// What a snapshot holds of a file, of no more than `most` bytes.
    pub(super) fn read(store: &Store, tree: &str, path: &str, most: u64) -> Result<Vec<u8>> {
        let (_, id) = store.entries(tree)?.remove(Path::new(path)).unwrap();
        let mut held = Vec::new();
        store.blobs().copy(&id, most, &mut held)?;
        Ok(held)
    }

    /// The files a snapshot holds, by path.
    pub(super) fn held(store: &Store, tree: &str) -> Vec<String> {
        let entries = store.entries(tree).unwrap();
        entries
            .keys()
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    }

    pub(super) fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    /// The name of a snapshot of the files as they are now.
    pub(super) fn take(store: &Store) -> String {
        store.take(&mut || ()).unwrap().0
    }

    /// The names in the checkout that putting files back gave meanwhile.
    pub(super) fn beside(world: &World) -> Vec<PathBuf> {
        let listed = listing(&world.work()).into_iter().map(|(path, ..)| path);
        let named = |path: &PathBuf| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with(BESIDE)
        };
        listed.filter(named).collect()
    }

    /// Every file under `dir` with its size and when it was last written.
    fn listing(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
        let mut found = Vec::new();
        let mut folders = vec![dir.to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                let about = entry.metadata().unwrap();
                if about.is_dir() {
                    folders.push(entry.path());
                } else {
                    found.push((entry.path(), about.len(), about.modified().unwrap()));
                }
            }
        }
        found.sort();
        found
    }

    /// A snapshot holds the work as it is, staged or not and tracked or not,
    /// and taking it leaves the person's index, branch and repository alone.
    #[test]
    fn a_snapshot_holds_uncommitted_work_and_leaves_the_repository_as_it_was() {
        let world = World::new();
        std::fs::write(
            world.0.join("home").join(".gitconfig"),
            format!(
                "[core]\n\texcludesFile = {}\n",
                world.0.join("home").join("ignored").display()
            ),
        )
        .unwrap();
        std::fs::write(world.0.join("home").join("ignored"), "*.mine\n").unwrap();
        world.write(".gitignore", b"*.log\n");
        world.write("a.txt", b"one\n");
        world.write("dir/deep/f.txt", b"deep\n");
        world.git(&["add", "."]);
        world.git(&["commit", "--quiet", "-m", "first"]);
        // Staged, then changed again without staging; and a file Git has never seen.
        world.write("a.txt", b"one\ntwo\n");
        world.git(&["add", "a.txt"]);
        world.write("a.txt", b"one\ntwo\nthree\n");
        world.write("new.txt", b"new\n");
        // What Git ignores, by the repository's rules and the person's, and what may hold a secret.
        world.write("build.log", b"ignored\n");
        world.write("notes.mine", b"ignored by the person\n");
        world.write(".env", b"KEY=synthetic\n");
        world.write(".env.local", b"KEY=synthetic\n");
        world.write("dir/credentials.json", b"{}\n");
        world.write("dir/.credentials.json", b"{}\n");
        // And what a putting back that was stopped left half written.
        world.write(&format!("dir/{BESIDE}1-0"), b"half\n");
        let said = |world: &World| {
            (
                world.git(&["status", "--porcelain=v2", "--branch"]),
                world.git(&["rev-parse", "HEAD"]),
                world.git(&["for-each-ref"]),
                world.git(&["diff", "--cached"]),
            )
        };
        let before = said(&world);
        let kept = listing(&world.work().join(".git"));

        let store = world.store();
        let tree = take(&store);

        assert_eq!(listing(&world.work().join(".git")), kept);
        assert_eq!(said(&world), before);
        assert_eq!(
            before
                .0
                .lines()
                .filter(|line| line.contains("a.txt"))
                .count(),
            1
        );
        assert!(
            before.0.contains(" MM "),
            "staged and unstaged: {}",
            before.0
        );
        assert_eq!(
            held(&store, &tree),
            [".gitignore", "a.txt", "dir/deep/f.txt", "new.txt"]
        );
        let read = |path: &str| read(&store, &tree, path, 1024).unwrap();
        assert_eq!(read("a.txt"), b"one\ntwo\nthree\n");
        assert_eq!(read("new.txt"), b"new\n");
        // Taken again with nothing changed, it is the same snapshot.
        let kept = listing(&world.work().join(".git"));
        assert_eq!(take(&store), tree);
        assert_eq!(listing(&world.work().join(".git")), kept);
    }

    /// Git can be stopped in the middle, as by a file cut short while it reads
    /// that, and leaves its lock behind: the snapshot is taken all the same.
    #[test]
    fn a_snapshot_git_was_stopped_in_is_taken_again() {
        let world = World::new();
        let much = std::fs::File::create(world.work().join("much.bin")).unwrap();
        much.set_len(SLOW + 1).unwrap();
        let store = world.store();
        let lock = world.0.join("store").join("index.lock");
        // Called when all is listed, and nothing kept yet.
        let taken = store.take(&mut || std::fs::write(&lock, b"").unwrap());
        assert_eq!(held(&store, &taken.unwrap().0), ["much.bin"]);
        assert!(!lock.exists());
    }

    /// A first snapshot that copies much says so before it does, once: the
    /// next has little to copy.
    #[test]
    fn a_first_snapshot_of_much_is_said_to_be_coming() {
        let world = World::new();
        world.write("small.txt", b"small\n");
        let store = world.store();
        let mut waits = 0;
        store.take(&mut || waits += 1).unwrap();
        assert_eq!(waits, 0, "little to copy");

        let other = Store::open(&world.0.join("other"), &world.work(), &world.environment());
        let other = other.unwrap();
        let much = std::fs::File::create(world.work().join("much.bin")).unwrap();
        much.set_len(SLOW + 1).unwrap();
        let first = other.take(&mut || waits += 1).unwrap().0;
        assert_eq!(waits, 1);
        world.write("small.txt", b"changed\n");
        assert_ne!(other.take(&mut || waits += 1).unwrap().0, first);
        assert_eq!(waits, 1, "said once");
    }

    /// Nothing the repository's settings name is started by a snapshot.
    #[test]
    fn nothing_the_repository_names_is_started() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        let marker = world.0.join("started");
        let hook = world.0.join("hook");
        std::fs::write(
            &hook,
            format!("#!/bin/sh\necho started >>{}\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        world.git(&["config", "core.fsmonitor", &hook.to_string_lossy()]);
        let store = world.store();
        let tree = take(&store);
        assert_eq!(held(&store, &tree), ["a.txt"]);
        assert!(!marker.exists());
        // The person's own Git does start it: the setting is one that takes effect.
        world.git(&["status"]);
        assert!(marker.exists());
    }
}
