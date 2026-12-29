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
use git::{BARE, GIT, covered, joined, names, reading, repository, run, told, unsure};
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

/// The folder holds more than a snapshot covers.
#[derive(Debug)]
pub struct TooLarge;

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

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the files here are more than {} MiB together",
            LARGEST >> 20
        )
    }
}

impl std::error::Error for TooLarge {}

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
            Err(why) => {
                // Git's own words for it, in the one language it is run in here.
                let said = format!("{why:#}");
                if !said.contains("not a git repository") && !said.contains(BARE) {
                    return Err(why);
                }
                Vec::new()
            }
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
            return Err(TooLarge.into());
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

    /// What the snapshot `tree` holds of the file `path`: nothing when it
    /// has no such file, and an error for one of more than `most` bytes.
    pub fn read(&self, tree: &str, path: &Path, most: u64) -> Result<Option<Vec<u8>>> {
        let entries = self.entries(tree)?;
        let Some((_, id)) = entries.get(path) else {
            return Ok(None);
        };
        let mut held = Vec::new();
        self.blobs().copy(id, most, &mut held)?;
        Ok(Some(held))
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
    use std::os::unix::fs::{PermissionsExt, symlink};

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
        let read = |path: &str| store.read(&tree, Path::new(path), 1024).unwrap();
        assert_eq!(read("a.txt").unwrap(), b"one\ntwo\nthree\n");
        assert_eq!(read("new.txt").unwrap(), b"new\n");
        assert_eq!(read("build.log"), None);
        // Taken again with nothing changed, it is the same snapshot.
        let kept = listing(&world.work().join(".git"));
        assert_eq!(take(&store), tree);
        assert_eq!(listing(&world.work().join(".git")), kept);
    }

    /// What two snapshots differ in is told file by file: added, changed or
    /// deleted, with its lines where it is text.
    #[test]
    fn what_changed_between_two_snapshots_is_told_file_by_file() {
        let world = World::new();
        world.write("keep.txt", b"kept\n");
        world.write("edit.txt", b"a\nb\nc\n");
        world.write("gone.txt", b"going\n");
        world.write("bin.dat", b"\x00\x01\x02");
        world.write("run.sh", b"#!/bin/sh\n");
        let store = world.store();
        let first = take(&store);
        world.write("edit.txt", b"a\nB\nc\nd\n");
        std::fs::remove_file(world.work().join("gone.txt")).unwrap();
        world.write("moved.txt", b"going\n");
        world.write("made/new.txt", b"x\ny\n");
        world.write("bin.dat", b"\x00\x01\x03\x04");
        world.chmod("run.sh", 0o755);
        let second = take(&store);
        let changes = store.changes(&first, &second).unwrap();
        let told = |change: &Change| {
            let path = change.path.to_string_lossy().into_owned();
            (change.how(), path, change.lines, change.mode_alone())
        };
        let change = |how, path: &str, lines, mode| (how, path.to_owned(), lines, mode);
        assert_eq!(
            changes.iter().map(told).collect::<Vec<_>>(),
            [
                change(How::Changed, "bin.dat", None, false),
                change(How::Changed, "edit.txt", Some((2, 1)), false),
                change(How::Deleted, "gone.txt", Some((0, 1)), false),
                change(How::Added, "made/new.txt", Some((2, 0)), false),
                change(How::Added, "moved.txt", Some((1, 0)), false),
                change(How::Changed, "run.sh", Some((0, 0)), true),
            ]
        );
        // Each side is what its own snapshot holds of the file.
        let (was, is) = (
            store.entries(&first).unwrap(),
            store.entries(&second).unwrap(),
        );
        for change in &changes {
            assert_eq!(change.was.as_ref(), was.get(&change.path));
            assert_eq!(change.is.as_ref(), is.get(&change.path));
        }
        assert_eq!(store.changes(&first, &first).unwrap(), []);
        assert!(store.changes(&first, "HEAD").is_err());
        assert!(store.changes("--output=/tmp/x", &first).is_err());
    }

    /// A file Git still tracks behind a folder that became a link, at any
    /// depth, is no part of a snapshot: the link is, as a link, and the
    /// snapshot is still taken.
    #[test]
    fn a_tracked_file_behind_a_folder_that_became_a_link_is_left_out() {
        let world = World::new();
        world.write("keep.txt", b"kept\n");
        world.write("d/f.txt", b"in d\n");
        world.write("a/b/f.txt", b"in a/b\n");
        world.git(&["add", "."]);
        world.git(&["commit", "--quiet", "-m", "first"]);
        let store = world.store();
        let first = take(&store);
        assert_eq!(held(&store, &first), ["a/b/f.txt", "d/f.txt", "keep.txt"]);

        let outside = world.0.join("outside");
        std::fs::create_dir_all(outside.join("b")).unwrap();
        std::fs::write(outside.join("f.txt"), b"theirs\n").unwrap();
        std::fs::write(outside.join("b").join("f.txt"), b"theirs too\n").unwrap();
        for folder in ["d", "a"] {
            std::fs::remove_dir_all(world.work().join(folder)).unwrap();
            symlink(&outside, world.work().join(folder)).unwrap();
        }
        // Git lists both still, as its index has them.
        let listed = world.git(&["ls-files"]);
        assert_eq!(listed, "a/b/f.txt\nd/f.txt\nkeep.txt\n");
        let second = take(&store);
        assert_eq!(held(&store, &second), ["a", "d", "keep.txt"]);
        let entries = store.entries(&second).unwrap();
        let modes: Vec<u32> = entries.values().map(|(mode, _)| *mode).collect();
        assert_eq!(modes, [0o120_000, 0o120_000, 0o100_644]);
    }

    /// A folder that cannot be looked into is noted, though Git says nothing
    /// of it but a warning: what is in it is not new once it can be.
    #[test]
    fn a_folder_that_cannot_be_looked_into_is_noted() {
        let world = World::new();
        for path in ["closed/draft", "deep/it's/draft", "seen/draft", "open/a"] {
            world.write(path, b"mine\n");
        }
        // Neither one that cannot be listed nor one that can be, and not entered.
        world.chmod("closed", 0o000);
        world.chmod("deep/it's", 0o000);
        world.chmod("seen", 0o444);
        let open = || {
            for path in ["closed", "deep/it's", "seen"] {
                world.chmod(path, 0o755);
            }
        };
        if std::fs::read_dir(world.work().join("closed")).is_ok() {
            // Whoever runs this can read anything: there is nothing to prove.
            return open();
        }
        let store = world.store();
        let taken = store.take(&mut || ()).and_then(|(tree, notes)| {
            let notes = store.notes(&store.keep(&notes)?)?;
            Ok((
                held(&store, &tree),
                notes,
                store.there(Path::new("closed/draft")),
            ))
        });
        open();
        let (held, notes, there) = taken.unwrap();
        assert_eq!(held, ["open/a"]);
        for path in ["closed/draft", "deep/it's/draft", "seen/draft"] {
            assert!(notes.passed(Path::new(path)), "{path}");
        }
        for path in ["open/b", "deep/b", "b"] {
            assert!(!notes.passed(Path::new(path)), "{path}");
        }
        assert!(there, "nothing says it is gone");
    }

    /// A chat in a folder of a repository covers that folder alone, and a
    /// repository inside it is left out.
    #[test]
    fn a_snapshot_covers_the_chats_folder_and_no_repository_inside_it() {
        let world = World::new();
        world.write("top.txt", b"above\n");
        world.write("sub/in.txt", b"inside\n");
        world.write("sub/nested/theirs.txt", b"another repository's\n");
        // A folder of that name which is no repository: Git lists nothing in it.
        world.write("sub/plain/.git/x", b"no repository\n");
        world.write("sub/plain/y.txt", b"beside it\n");
        let nested = Command::new(GIT)
            .args(["init", "--quiet"])
            .current_dir(world.work().join("sub").join("nested"))
            .env_clear()
            .output()
            .unwrap();
        assert!(nested.status.success());
        // Nor is one that has no working tree, under any name: Git lists what is
        // in it as it does any file.
        world.git(&["init", "--quiet", "--bare", "sub/pushed"]);
        let sub = world.work().join("sub");
        let store = Store::open(&world.0.join("store"), &sub, &world.environment()).unwrap();
        let (tree, notes) = store.take(&mut || ()).unwrap();
        assert_eq!(held(&store, &tree), ["in.txt", "plain/y.txt"]);
        assert!(notes.passed(Path::new("pushed/HEAD")));
    }

    /// What was there before a turn is told from what is new by when it was made
    /// where it is new to its place, and by when it was last written, which a
    /// file moved from another disk keeps. Where nothing says when, it may have
    /// been; a file that is gone, or only runs now, holds nothing older.
    #[test]
    fn what_is_older_than_a_turn_is_told_by_when_it_was_made_or_written() {
        let world = World::new();
        for path in ["changed.txt", "over.txt", "gone.txt", "run.sh"] {
            world.write(path, b"one\n");
        }
        std::fs::write(world.0.join("moved.txt"), "moved\n").unwrap();
        std::fs::write(world.0.join("over.txt"), "over\n").unwrap();
        let store = world.store();
        let first = take(&store);
        // By more than the clock that files are dated by can be behind.
        let pause = || std::thread::sleep(Duration::from_millis(20));
        pause();
        let since = SystemTime::now();
        pause();
        world.write("changed.txt", b"two\n");
        world.write("new.txt", b"new\n");
        world.write("dated.txt", b"dated\n");
        let dated = std::fs::File::options()
            .write(true)
            .open(world.work().join("dated.txt"))
            .unwrap();
        dated.set_modified(SystemTime::UNIX_EPOCH).unwrap();
        for name in ["moved.txt", "over.txt"] {
            std::fs::rename(world.0.join(name), world.work().join(name)).unwrap();
        }
        std::fs::remove_file(world.work().join("gone.txt")).unwrap();
        world.chmod("run.sh", 0o755);
        let second = take(&store);
        let changes = store.changes(&first, &second).unwrap();
        let older = |since: Option<SystemTime>| -> Vec<&str> {
            let older = changes.iter().filter(|change| store.older(change, since));
            older.map(|change| change.path.to_str().unwrap()).collect()
        };
        assert_eq!(older(Some(since)), ["dated.txt", "moved.txt", "over.txt"]);
        let every = [
            "changed.txt",
            "dated.txt",
            "moved.txt",
            "new.txt",
            "over.txt",
        ];
        assert_eq!(older(None), every);
    }

    /// Where Git ignores the whole of the chat's folder nothing says what is in
    /// it: a repository made there later lists all of that as new.
    #[test]
    fn what_is_in_a_folder_git_ignores_whole_may_have_been_there() {
        let world = World::new();
        world.write(".gitignore", b"scratch/\n");
        world.write("scratch/mine.txt", b"mine\n");
        let scratch = world.work().join("scratch");
        let store = Store::open(&world.0.join("store"), &scratch, &world.environment()).unwrap();
        let (tree, notes) = store.take(&mut || ()).unwrap();
        assert_eq!(held(&store, &tree), Vec::<String>::new());
        let notes = store.notes(&store.keep(&notes).unwrap()).unwrap();
        for path in ["mine.txt", "deep/also.txt"] {
            assert!(notes.passed(Path::new(path)), "{path}");
        }
    }

    /// A folder in no working tree has no store, and says why.
    #[test]
    fn a_folder_in_no_working_tree_has_no_store() {
        let world = World::new();
        let plain = world.0.join("plain");
        std::fs::create_dir(&plain).unwrap();
        let open = |cwd: &Path| {
            let opened = Store::open(&world.0.join("store"), cwd, &world.environment());
            format!("{:#}", opened.unwrap_err())
        };
        assert_eq!(open(&plain), "this folder is not in a Git working tree");
        assert_eq!(
            open(&world.work().join(".git")),
            "this folder is not in a Git working tree"
        );
        assert!(!world.0.join("store").exists());
    }

    /// A store is its owner's alone, and a lock a stopped snapshot left in
    /// it does not stop the next.
    #[test]
    fn a_store_is_private_and_a_lock_left_in_it_is_cleared() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        let first = take(&world.store());
        let store = world.0.join("store");
        assert_eq!(
            std::fs::metadata(&store).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::write(store.join("index.lock"), b"").unwrap();
        world.write("a.txt", b"two\n");
        let second = take(&world.store());
        assert_ne!(first, second);
        // One can be stopped while the chat goes on, too.
        let open = world.store();
        assert_eq!(take(&open), second);
        std::fs::write(store.join("index.lock"), b"").unwrap();
        world.write("a.txt", b"three\n");
        assert_ne!(take(&open), second);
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

    /// A folder with more than a snapshot covers is not recorded, and
    /// nothing of it is read.
    #[test]
    fn more_than_a_snapshot_covers_is_not_recorded() {
        let world = World::new();
        world.write("small.txt", b"small\n");
        let large = std::fs::File::create(world.work().join("large.bin")).unwrap();
        large.set_len(LARGEST).unwrap();
        let store = world.store();
        let refused = store.take(&mut || ()).unwrap_err();
        assert!(refused.is::<TooLarge>(), "{refused:#}");
        assert_eq!(
            format!("{refused:#}"),
            "the files here are more than 256 MiB together"
        );
        std::fs::remove_file(world.work().join("large.bin")).unwrap();
        assert_eq!(held(&store, &take(&store)), ["small.txt"]);
    }

    /// A store kept inside the chat's folder, as the chats' own records
    /// are beside it, is no part of its snapshots: one never holds another.
    #[test]
    fn the_chats_own_files_are_no_part_of_a_snapshot() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        world.write("chats/one.jsonl", b"{}\n");
        world.write("chats/two.jsonl", b"{}\n");
        let open = |store: &str, cwd: &Path| {
            let dir = world.work().join("chats").join(store);
            Store::open(&dir, cwd, &world.environment()).unwrap()
        };
        let store = open("one.files", &world.work());
        assert!(store.empty());
        let first = take(&store);
        assert!(!store.empty());
        assert_eq!(held(&store, &first), ["a.txt"]);
        // The record grows and the store has its objects now: the same snapshot.
        world.write("chats/one.jsonl", b"{}\n{}\n");
        assert_eq!(take(&store), first);
        // A chat held in the chats' own folder covers nothing.
        let inside = open("two.files", &world.work().join("chats"));
        assert_eq!(held(&inside, &take(&inside)), Vec::<String>::new());
    }

    /// Only a file still there that the snapshot just taken lacks is told
    /// from one deleted: not one gone, one a folder stands in place of, or
    /// one the snapshot holds.
    #[test]
    fn a_file_still_there_that_a_snapshot_lacks_is_told_from_one_deleted() {
        let world = World::new();
        for name in [
            "kept.txt",
            "ignored.txt",
            "gone.txt",
            "folder",
            "away/x.txt",
        ] {
            world.write(name, b"held\n");
        }
        let store = world.store();
        let before = take(&store);
        // What a link leads to is not here.
        std::fs::rename(world.work().join("away"), world.0.join("away")).unwrap();
        symlink(world.0.join("away"), world.work().join("away")).unwrap();
        world.write(".git/info/exclude", b"ignored.txt\n");
        std::fs::remove_file(world.work().join("gone.txt")).unwrap();
        std::fs::remove_file(world.work().join("folder")).unwrap();
        world.write("folder/inner.txt", b"inner\n");
        let now = take(&store);
        let changes = store.changes(&before, &now).unwrap();
        let deleted: Vec<&Path> = changes
            .iter()
            .filter(|change| change.how() == How::Deleted)
            .map(|change| change.path.as_path())
            .collect();
        let gone = ["away/x.txt", "folder", "gone.txt", "ignored.txt"];
        assert_eq!(deleted, paths(&gone));
        let asked = deleted
            .into_iter()
            .chain([Path::new("kept.txt"), Path::new("never.txt")]);
        let unkept = store.unkept(&now, asked).unwrap();
        assert_eq!(unkept, BTreeSet::from([PathBuf::from("ignored.txt")]));
    }

    /// A file that cannot be read stops the snapshot, which names it: a
    /// turn's changes are told from all the files or from none.
    #[test]
    fn a_file_that_cannot_be_read_stops_the_snapshot_and_is_named() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        world.write("closed.txt", b"closed\n");
        world.chmod("closed.txt", 0o000);
        if std::fs::File::open(world.work().join("closed.txt")).is_ok() {
            // Whoever runs this can read anything: there is nothing to prove.
            return;
        }
        let store = world.store();
        let refused = format!("{:#}", store.take(&mut || ()).unwrap_err());
        assert_eq!(
            refused,
            "git: error: open(\"closed.txt\"): Permission denied"
        );
        world.chmod("closed.txt", 0o600);
        let tree = take(&store);
        assert_eq!(held(&store, &tree), ["a.txt", "closed.txt"]);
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
