//! Snapshots of the working files a chat's agents change, kept in a store of
//! the chat's own: what a turn changed is the difference of two, and a file
//! can be put back as one has it. ⚠ The developer's repository is only
//! read: nothing here writes its index, its branches or its objects.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};

use super::runs::View;
use crate::auth::storage::private_dir;
use crate::transport::printable;

pub(crate) const GIT: &str = "/usr/bin/git";

/// A store reads every file as its bytes, whatever the folder's own
/// attributes say of line endings and filters.
const AS_BYTES: &str = "* -text -eol -filter -ident -working-tree-encoding\n";

/// The most a snapshot covers, in bytes of files: a folder with more is not
/// recorded, since every chat would copy it, and its first turn would wait.
const LARGEST: u64 = 1 << 28;

/// A first snapshot of more than this, in bytes of files, is said to be
/// coming: it copies every one, and a turn waits for it.
const SLOW: u64 = 1 << 25;

/// What a file being put back is called until it is whole. No snapshot
/// covers a name that starts so.
const UNFINISHED: &str = ".telmoni-put-back-";

/// Why a file is left that the snapshot taken before putting back lacks.
const UNKEPT: &str = "no snapshot holds what is there now";

/// The folder holds more than a snapshot covers.
#[derive(Debug)]
struct TooLarge;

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

/// How a later snapshot has a file an earlier one had otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum How {
    Added,
    Changed,
    Deleted,
}

/// How two snapshots that came of one go together.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Merged {
    /// The snapshot that holds what both changed.
    Clean(String),
    /// A snapshot that holds what both changed, with both sides marked in
    /// each file whose changes do not go together, and those files.
    Conflicts(String, Vec<PathBuf>),
}

/// Who wrote the objects that name two snapshots for a merge: no person,
/// and at no time, so the same snapshots are named the same again.
const MERGING: [(&str, &str); 6] = [
    ("GIT_AUTHOR_NAME", "Telmoni"),
    ("GIT_AUTHOR_EMAIL", "telmoni@localhost"),
    ("GIT_AUTHOR_DATE", "@0 +0000"),
    ("GIT_COMMITTER_NAME", "Telmoni"),
    ("GIT_COMMITTER_EMAIL", "telmoni@localhost"),
    ("GIT_COMMITTER_DATE", "@0 +0000"),
];

/// A checkout of a run's own, which its agent changes, as a store reads it.
#[derive(Debug)]
struct Apart {
    /// The folder in it that snapshots are of, from its top.
    within: PathBuf,
    /// The run's own folder on this machine: the index its snapshots are
    /// taken with is kept there, beside the ignore rules it began with.
    own: PathBuf,
    view: View,
}

/// The index a run's snapshots are taken with, in its own folder.
const INDEX: &str = "index";

/// A name in a run's own folder that no file has: its checkout is listed
/// against no index, so each file there is listed.
const NO_INDEX: &str = "no-index";

/// The ignore rules a run began with, in its own folder: what
/// [`Store::rules`] gave.
pub(super) const RULES: &str = "exclude";

/// One file that differs between two snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Change {
    pub(super) how: How,
    /// The file, from the chat's folder.
    pub(super) path: PathBuf,
    /// The lines added and removed; none for a file that is not text.
    pub(super) lines: Option<(u64, u64)>,
}

/// A chat's snapshots: a bare Git store of the files under its folder that
/// Git lists there, tracked or not ignored.
#[derive(Debug)]
pub(super) struct Store {
    dir: PathBuf,
    cwd: PathBuf,
    /// The folder the store is kept in, from the chat's folder, when it is
    /// inside it: no snapshot covers the chats' own records and stores.
    own: Option<PathBuf>,
    /// What Git needs of the environment to honour the person's ignore rules.
    environment: Vec<(&'static str, OsString)>,
    /// The developer's repository's objects, as Git is told of them, where
    /// the store reads the last commit's files from them: see
    /// [`Store::committed`].
    objects: Option<OsString>,
    /// The run's checkout the folder is in, when it is no folder of the
    /// developer's: see [`Store::apart`].
    apart: Option<Apart>,
}

impl Store {
    /// Opens the store in `dir`, made if it is not there, for the files
    /// under `cwd`: an error when `cwd` is in no Git working tree.
    pub(super) fn open(
        dir: &Path,
        cwd: &Path,
        environment: &[(&'static str, OsString)],
    ) -> Result<Self> {
        Self::made(dir, cwd, environment, false)
    }

    /// As [`Store::open`], for a store that reads the last commit's files
    /// ([`Store::committed`]): made to name what it holds as the
    /// developer's repository does, since it reads from that one.
    pub(super) fn open_beside(
        dir: &Path,
        cwd: &Path,
        environment: &[(&'static str, OsString)],
    ) -> Result<Self> {
        Self::made(dir, cwd, environment, true)
    }

    fn made(
        dir: &Path,
        cwd: &Path,
        environment: &[(&'static str, OsString)],
        beside: bool,
    ) -> Result<Self> {
        let mut store = Self {
            dir: dir.to_owned(),
            cwd: cwd.to_owned(),
            own: None,
            environment: environment.to_vec(),
            objects: None,
            apart: None,
        };
        let inside = run(
            store.theirs().args(["rev-parse", "--is-inside-work-tree"]),
            None,
        );
        let inside = match inside {
            // Git's own words for it, in the one language it is run in here.
            Err(why) if format!("{why:#}").contains("not a git repository") => Vec::new(),
            inside => inside?,
        };
        if inside.trim_ascii() != b"true" {
            bail!("this folder is not in a Git working tree");
        }
        if dir.join("HEAD").is_file() {
            // A chat's store has one user: a lock found in it was left by a
            // snapshot that was stopped.
            let _ = std::fs::remove_file(dir.join("index.lock"));
        } else {
            private_dir(&dir.join("info"))?;
            // Written first: a store that Git has made always has it.
            std::fs::write(dir.join("info").join("attributes"), AS_BYTES)?;
            let mut init = store.git();
            init.args(["init", "--quiet", "--bare", "--template="]);
            if beside {
                let names = run(
                    store.theirs().args(["rev-parse", "--show-object-format"]),
                    None,
                )?;
                let names = String::from_utf8_lossy(names.trim_ascii()).into_owned();
                if names.is_empty() || !names.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
                    bail!("this repository names its files in no way known here");
                }
                init.arg(format!("--object-format={names}"));
            }
            run(init.arg(dir), None)?;
        }
        store.own = own(dir, cwd);
        Ok(store)
    }

    /// The store in `dir`, which a chat has made, for the folder `within`
    /// of a run's checkout at `top`: its snapshots go where the chat's do,
    /// taken with an index kept in `own`, the run's own folder, so the
    /// chat's are not disturbed. ⚠ Once its agent has been started, the
    /// checkout is read only by a Git started as `view` says, and its own
    /// repository, whose settings are the agent's to write, is never opened.
    pub(super) fn apart(
        dir: &Path,
        top: &Path,
        within: &Path,
        own: &Path,
        view: View,
    ) -> Result<Self> {
        if !dir.join("HEAD").is_file() {
            bail!("this chat has no snapshot of the files");
        }
        if !downward(within) {
            bail!("the folder is outside its checkout");
        }
        Ok(Self {
            dir: dir.to_owned(),
            cwd: top.to_owned(),
            own: None,
            environment: Vec::new(),
            objects: None,
            apart: Some(Apart {
                within: within.to_owned(),
                own: own.to_owned(),
                view,
            }),
        })
    }

    /// Whether no snapshot has been taken yet: the first copies every file.
    fn empty(&self) -> bool {
        !self.dir.join("index").exists()
    }

    /// Where the store is kept.
    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    /// Git in the chat's folder, told nothing of the person's settings.
    fn git(&self) -> Command {
        sealed(GIT, &self.cwd)
    }

    /// Git on the store as a run's checkout is read: started as its view
    /// says, the checkout its working tree, with `index` of the run's own.
    /// A name it is given is a file's, and no pattern.
    fn confined(&self, apart: &Apart, index: &str) -> Command {
        let mut start = apart.view.start.iter();
        let program = start.next().map_or(OsStr::new(GIT), |program| program);
        let mut git = sealed(program, &self.cwd);
        git.args(start)
            .env("GIT_LITERAL_PATHSPECS", "1")
            .env("GIT_INDEX_FILE", apart.view.own.join(index));
        git.arg("--git-dir")
            .arg(&apart.view.store)
            .arg("--work-tree")
            .arg(&apart.view.work);
        git
    }

    /// Git on the store, the chat's folder its working tree: for a run's
    /// checkout, as that is read.
    fn ours(&self) -> Command {
        if let Some(apart) = &self.apart {
            return self.confined(apart, INDEX);
        }
        self.plain()
    }

    /// Git on the store, the chat's folder its working tree, as it is here.
    fn plain(&self) -> Command {
        let mut git = self.git();
        git.arg("--git-dir")
            .arg(&self.dir)
            .arg("--work-tree")
            .arg(&self.cwd);
        git
    }

    /// Takes `names`, each ended with a zero byte, out of the store's index.
    fn forget(&self, names: &[u8]) -> Result<()> {
        if !names.is_empty() {
            run(
                self.ours()
                    .args(["update-index", "--force-remove", "-z", "--stdin"]),
                Some(names),
            )?;
        }
        Ok(())
    }

    /// Git on the store to read what it holds, with the developer's
    /// repository's objects in reach where the last commit's files were
    /// read from them. ⚠ Never for what writes an object: Git marks one it
    /// would write as newly used where it finds it, the developer's
    /// repository included.
    fn reading(&self) -> Command {
        let mut git = self.ours();
        if let Some(objects) = &self.objects {
            git.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects);
        }
        git
    }

    /// [`theirs`] in the chat's folder.
    fn theirs(&self) -> Command {
        theirs(&self.cwd, &self.environment)
    }

    /// The files the last commit holds under the folder, as a snapshot
    /// would hold them: none for a folder no commit holds. ⚠ From here on
    /// the store reads the developer's repository's objects where it has
    /// none of its own, and what it holds is whole only beside them: for
    /// a store made for one look ([`Store::open_beside`]) and deleted
    /// after it, never a chat's.
    pub(super) fn committed(&mut self) -> Result<String> {
        let objects = line(self.theirs().args(["rev-parse", "--git-path", "objects"]))?;
        let objects = path(&objects).context("the repository's objects are at no path")?;
        self.objects = Some(alternate(&self.cwd.join(objects)));
        // The folder, from the top of the repository, ends in a slash.
        let within = line(self.theirs().args(["rev-parse", "--show-prefix"]))?;
        let within = within.strip_suffix(b"/").unwrap_or(&within);
        let mut held = OsString::from(if within.is_empty() {
            "HEAD^{tree}"
        } else {
            "HEAD:"
        });
        held.push(path(within).context("this folder is at no path")?);
        // No commit yet, or none that holds a folder here, resolves to
        // nothing: so does a commit that holds a file by the folder's name.
        let tree = self
            .resolved(&held)
            .and_then(|id| self.resolved(OsStr::new(&format!("{id}^{{tree}}"))));
        match &tree {
            Some(tree) => run(self.reading().args(["read-tree", tree]), None)?,
            None => run(self.ours().args(["read-tree", "--empty"]), None)?,
        };
        // Each is `<mode> <name> <stage><TAB><path>`.
        let listed = run(self.ours().args(["ls-files", "--stage", "-z"]), None)?;
        let left_out = names(&listed).filter_map(|row| {
            let (head, name) = tabbed(row)?;
            // A repository inside the folder is no file of this one's.
            let file = !head.starts_with(b"160000 ");
            (!file || !covered(name)).then_some(name)
        });
        self.forget(&joined(left_out))?;
        // ⚠ Written with the developer's objects out of reach, so that
        // nothing there is marked: the files it lists stay theirs to hold.
        object(&run(
            self.ours().args(["write-tree", "--missing-ok"]),
            None,
        )?)
    }

    /// The ignore rules a run's checkout is listed by, beyond the files in
    /// it that say what is ignored: the person's own, then this
    /// repository's, which Git lets decide over those.
    pub(super) fn rules(&self) -> Result<Vec<u8>> {
        let top = said(self.theirs().args(["rev-parse", "--show-toplevel"]))?;
        // Asked of Git, which knows each file of settings that may name them.
        let asked = ["config", "--default", "", "--path", "--get"];
        let named = said(self.theirs().args(asked).arg("core.excludesFile"))?;
        let own = named.or_else(|| {
            let of = |key: &str| {
                let set = |(name, value): &&(&str, OsString)| *name == key && !value.is_empty();
                let value = self.environment.iter().find(set)?;
                Some(PathBuf::from(&value.1))
            };
            let settings = of("XDG_CONFIG_HOME").or_else(|| Some(of("HOME")?.join(".config")))?;
            Some(settings.join("git").join("ignore"))
        });
        let theirs = said(
            self.theirs()
                .args(["rev-parse", "--git-path", "info/exclude"]),
        )?;
        // A file of the person's named from no fixed place is from the top
        // of the repository, where Git reads it.
        let top = top.unwrap_or_else(|| self.cwd.clone());
        let files = [
            own.map(|file| top.join(file)),
            theirs.map(|file| self.cwd.join(file)),
        ];
        let mut rules = Vec::new();
        for file in files.into_iter().flatten() {
            if let Ok(held) = std::fs::read(file) {
                rules.extend(held);
                rules.push(b'\n');
            }
        }
        Ok(rules)
    }

    /// Where the folder is in the developer's repository: the top of its
    /// working tree, and the folder from there.
    pub(super) fn whereabouts(&self) -> Result<(PathBuf, PathBuf)> {
        let top = said(self.theirs().args(["rev-parse", "--show-toplevel"]))?;
        let top = top.context("this repository has no working tree")?;
        let within = said(self.theirs().args(["rev-parse", "--show-prefix"]))?;
        Ok((top, within.unwrap_or_default()))
    }

    /// The commit the developer's repository is at: none before its first.
    pub(super) fn head(&self) -> Option<String> {
        self.resolved(OsStr::new("HEAD^{commit}"))
    }

    /// The object `rev` names in the developer's repository, if any.
    fn resolved(&self, rev: &OsStr) -> Option<String> {
        let mut git = self.theirs();
        git.args(["rev-parse", "--verify", "--quiet", "--end-of-options"]);
        object(&run(git.arg(rev), None).ok()?).ok()
    }

    /// Records the files as they are now, and returns the snapshot's name.
    /// `wait` is called first when it will take a while.
    pub(super) fn take(&self, wait: &mut dyn FnMut()) -> Result<String> {
        let listed = self.listed()?;
        let held = run(self.ours().args(["ls-files", "-z"]), None)?;
        // What a run's checkout began with stays listed while it is there,
        // as a repository keeps what it tracks though it be ignored.
        let begun = names(&held).filter(|_| self.apart.is_some());
        let mut folders = HashMap::new();
        let mut there: BTreeSet<&[u8]> = BTreeSet::new();
        let mut size = 0u64;
        for name in names(&listed).chain(begun).filter(|name| self.covers(name)) {
            if there.contains(name) {
                continue;
            }
            let found = path_of(name)
                .filter(|path| !self.own.as_ref().is_some_and(|own| path.starts_with(own)))
                .and_then(|path| self.found(&path, &mut folders));
            if let Some(found) = found {
                size = size.saturating_add(found.len());
                there.insert(name);
            }
        }
        if size > LARGEST {
            return Err(TooLarge.into());
        }
        if size > SLOW && self.empty() {
            wait();
        }
        // What is gone leaves first: a folder can stand where a file did.
        self.forget(&joined(names(&held).filter(|name| !there.contains(name))))?;
        // `--remove` is for a file deleted since it was listed.
        run(
            self.ours()
                .args(["update-index", "--add", "--remove", "-z", "--stdin"]),
            Some(&joined(there.iter().copied())),
        )?;
        let tree = object(&run(self.ours().arg("write-tree"), None)?)?;
        match &self.apart {
            Some(apart) => self.of_folder(apart, &tree),
            None => Ok(tree),
        }
    }

    /// The files a snapshot may hold, each name ended with a zero byte:
    /// those Git lists in the folder, tracked or not ignored. In a run's
    /// checkout, those there that its ignore rules do not leave out, named
    /// from its top: listed against no index, its own repository never
    /// being opened.
    fn listed(&self) -> Result<Vec<u8>> {
        let Some(apart) = &self.apart else {
            return run(&mut listing(&self.cwd, &self.environment), None);
        };
        let mut rules = OsString::from("--exclude-from=");
        rules.push(apart.view.own.join(RULES));
        let folder = apart.within.as_os_str();
        let mut git = self.confined(apart, NO_INDEX);
        git.args(["ls-files", "--others", "--exclude-standard"])
            .arg(rules)
            .args(["-z", "--"])
            .arg(if folder.is_empty() {
                OsStr::new(".")
            } else {
                folder
            });
        run(&mut git, None)
    }

    /// Whether a snapshot covers the file Git names `name`: in a run's
    /// checkout, one in the folder, by its name from there.
    fn covers(&self, name: &[u8]) -> bool {
        match &self.apart {
            Some(apart) => under(&apart.within, name).is_some_and(covered),
            None => covered(name),
        }
    }

    /// The snapshot of the folder alone that `tree`, one of a run's whole
    /// checkout, holds: of no file where it holds no such folder.
    fn of_folder(&self, apart: &Apart, tree: &str) -> Result<String> {
        if apart.within.as_os_str().is_empty() {
            return Ok(tree.to_owned());
        }
        let mut git = self.ours();
        git.args(["ls-tree", "-d", "-z", tree, "--"])
            .arg(&apart.within);
        let listed = run(&mut git, None)?;
        // Each is `<mode> tree <name><TAB><path>`.
        let folder = names(&listed).find_map(|row| {
            let (head, name) = tabbed(row)?;
            let id = std::str::from_utf8(head.strip_prefix(b"040000 tree ")?).ok()?;
            let is = name == apart.within.as_os_str().as_encoded_bytes();
            (is && named(id).is_ok()).then(|| id.to_owned())
        });
        if let Some(folder) = folder {
            return Ok(folder);
        }
        object(&run(self.ours().arg("mktree"), Some(b""))?)
    }

    /// Makes the folder of a run's checkout hold what the snapshot `tree`
    /// holds: each of its files written as it has it, and each file there
    /// that it lacks and could hold deleted. ⚠ Only for a checkout no agent
    /// has been started in: it is written by Git as this machine has it.
    pub(super) fn lay_out(&self, tree: &str) -> Result<()> {
        let Some(apart) = &self.apart else {
            bail!("files are laid out only in a run's own checkout");
        };
        let entries = self.entries(tree)?;
        // The last commit may have something else where the folder is.
        let mut folder = self.cwd.clone();
        for part in apart.within.components() {
            folder.push(part);
            if folder.symlink_metadata().is_ok_and(|found| !found.is_dir()) {
                std::fs::remove_file(&folder)?;
            }
        }
        std::fs::create_dir_all(&folder)?;
        let mut there = Vec::new();
        files_under(&folder, Path::new(""), &mut there)?;
        for path in there {
            let name = path.as_os_str().as_encoded_bytes();
            if covered(name) && !entries.contains_key(&path) {
                self.delete(&apart.within.join(&path), true)?;
            }
        }
        // A folder those deletions emptied went with them.
        std::fs::create_dir_all(&folder)?;
        let laying = || {
            let mut git = self.plain();
            git.env("GIT_INDEX_FILE", apart.own.join(INDEX));
            git
        };
        run(laying().args(["read-tree", "--empty"]), None)?;
        let mut read = laying();
        read.arg("read-tree");
        if !apart.within.as_os_str().is_empty() {
            let mut under = OsString::from("--prefix=");
            under.push(&apart.within);
            under.push("/");
            read.arg(under);
        }
        run(read.arg(tree), None)?;
        // `--index` keeps when each was written, so a snapshot of the
        // checkout reads only what has changed since.
        run(
            laying().args(["checkout-index", "--all", "--force", "--index"]),
            None,
        )?;
        Ok(())
    }

    /// Merges into the snapshot `ours` what changed from `base` to
    /// `theirs`, both having come of `base`. `label` names `theirs` where
    /// a file is marked as changed by both. ⚠ Nothing is written but to
    /// the store: no file in any folder.
    pub(super) fn merged(
        &self,
        base: &str,
        ours: &str,
        theirs: &str,
        label: &str,
    ) -> Result<Merged> {
        let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        if label.is_empty() || label == "yours" || !label.bytes().all(plain) {
            bail!("`{}` names no side of a merge", printable(label));
        }
        // Git merges commits: each snapshot is named by one, `base` before both.
        let named_by = |tree: &str, before: Option<&str>| -> Result<String> {
            named(tree)?;
            let mut git = self.ours();
            git.args(["commit-tree", tree]).envs(MERGING);
            if let Some(before) = before {
                git.args(["-p", before]);
            }
            object(&run(&mut git, Some(b"snapshot\n"))?)
        };
        let before = named_by(base, None)?;
        let sides = [
            ("yours", named_by(ours, Some(&before))?),
            (label, named_by(theirs, Some(&before))?),
        ];
        // Named as a conflict is to mark them: the developer's side and the other.
        for (side, id) in &sides {
            let name = format!("refs/heads/{side}");
            run(self.ours().args(["update-ref", &name, id]), None)?;
        }
        let mut git = self.ours();
        git.args(["merge-tree", "--write-tree", "--name-only", "-z"])
            .args(["--no-messages", "yours", label])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let done = git.output().with_context(|| starting(&git))?;
        // The merged snapshot's name, then each file marked as changed by both.
        let mut said = names(&done.stdout);
        let tree = said
            .next()
            .and_then(|tree| std::str::from_utf8(tree).ok())
            .filter(|tree| named(tree).is_ok());
        match (done.status.code(), tree) {
            (Some(0), Some(tree)) => Ok(Merged::Clean(tree.to_owned())),
            // ⚠ Git ends so for an error too, but then names no snapshot.
            (Some(1), Some(tree)) => {
                let mut both: Vec<PathBuf> = said.filter_map(path_of).collect();
                both.dedup();
                Ok(Merged::Conflicts(tree.to_owned(), both))
            }
            // How Git ends when it knows no such way to merge.
            (Some(129), _) => bail!("merging snapshots needs Git 2.38 or later"),
            _ => Err(failed(&done.stderr)),
        }
    }

    /// What is at `path` when a snapshot covers it: a file or a link, in
    /// folders that are folders. ⚠ Never one reached through a link, which
    /// leads out of what the chat's folder holds.
    fn found(
        &self,
        path: &Path,
        folders: &mut HashMap<PathBuf, bool>,
    ) -> Option<std::fs::Metadata> {
        if let Some(folder) = above(path)
            && !self.real(folder, folders)
        {
            return None;
        }
        let found = self.cwd.join(path).symlink_metadata().ok()?;
        (found.is_file() || found.is_symlink()).then_some(found)
    }

    /// Whether `folder` is one, and so is each folder above it up to the
    /// chat's.
    fn real(&self, folder: &Path, known: &mut HashMap<PathBuf, bool>) -> bool {
        if let Some(real) = known.get(folder) {
            return *real;
        }
        let real = above(folder).is_none_or(|above| self.real(above, known))
            && self
                .cwd
                .join(folder)
                .symlink_metadata()
                .is_ok_and(|found| found.is_dir());
        known.insert(folder.to_owned(), real);
        real
    }

    /// The files that differ between the snapshots `from` and `to`, in the
    /// order of their paths.
    pub(super) fn changes(&self, from: &str, to: &str) -> Result<Vec<Change>> {
        named(from)?;
        named(to)?;
        let compare = |how: &str| {
            run(
                self.reading()
                    .args(["diff-tree", "-r", "--no-renames", how, "-z", from, to]),
                None,
            )
        };
        let statuses = compare("--name-status")?;
        let counts = compare("--numstat")?;
        // Each count is `added<TAB>removed<TAB>path`, a `-` for what is not text.
        let number = |field: &[u8]| std::str::from_utf8(field).ok()?.parse::<u64>().ok();
        let mut lines = HashMap::new();
        for row in names(&counts) {
            let mut fields = row.splitn(3, |byte| *byte == b'\t');
            if let (Some(added), Some(removed), Some(name)) =
                (fields.next(), fields.next(), fields.next())
                && let (Some(added), Some(removed)) = (number(added), number(removed))
            {
                lines.insert(name, (added, removed));
            }
        }
        let mut fields = names(&statuses);
        let mut changes = Vec::new();
        while let (Some(status), Some(name)) = (fields.next(), fields.next()) {
            let Some(path) = path_of(name) else {
                continue;
            };
            let how = match status.first() {
                Some(b'A') => How::Added,
                Some(b'D') => How::Deleted,
                _ => How::Changed,
            };
            changes.push(Change {
                how,
                path,
                lines: lines.get(name).copied(),
            });
        }
        Ok(changes)
    }

    /// The files the snapshot `tree` holds: each one's mode, and the name of
    /// what it held.
    pub(super) fn entries(&self, tree: &str) -> Result<BTreeMap<PathBuf, (u32, String)>> {
        named(tree)?;
        let listed = run(self.reading().args(["ls-tree", "-r", "-z", tree]), None)?;
        let mut entries = BTreeMap::new();
        // Each is `<mode> <kind> <name><TAB><path>`.
        for row in names(&listed) {
            let Some((head, name)) = tabbed(row) else {
                continue;
            };
            let mut fields = head.split(|byte| *byte == b' ');
            let (Some(mode), Some(b"blob"), Some(id)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let mode = std::str::from_utf8(mode)
                .ok()
                .and_then(|mode| u32::from_str_radix(mode, 8).ok());
            if let (Some(mode), Ok(id), Some(path)) = (mode, std::str::from_utf8(id), path_of(name))
            {
                entries.insert(path, (mode, id.to_owned()));
            }
        }
        Ok(entries)
    }

    /// Which of `paths` are there now though the snapshot `kept`, just
    /// taken, has no such file: no snapshot covers what they hold, which is
    /// not their being deleted.
    pub(super) fn unkept<'a>(
        &self,
        kept: &str,
        paths: impl Iterator<Item = &'a Path>,
    ) -> Result<BTreeSet<PathBuf>> {
        let kept = self.entries(kept)?;
        let there = |path: &Path| {
            let found = self.cwd.join(path).symlink_metadata();
            found.is_ok_and(|found| !found.is_dir())
        };
        Ok(paths
            .filter(|path| !kept.contains_key(*path) && there(path))
            .map(Path::to_owned)
            .collect())
    }

    /// Which of `paths` putting back would leave as they are, things
    /// standing as they do, each with why: `kept` is the snapshot just taken.
    pub(super) fn refused<'a>(
        &self,
        kept: &str,
        paths: impl Iterator<Item = &'a Path>,
    ) -> Result<BTreeMap<PathBuf, String>> {
        let kept = self.entries(kept)?;
        Ok(paths
            .filter_map(|path| {
                let why = self.standing(path, kept.contains_key(path)).err()?;
                Some((path.to_owned(), format!("{why:#}")))
            })
            .collect())
    }

    /// What the snapshot `tree` holds of the file `path`: nothing when it
    /// has no such file, and an error for one of more than `most` bytes.
    pub(super) fn read(&self, tree: &str, path: &Path, most: u64) -> Result<Option<Vec<u8>>> {
        let entries = self.entries(tree)?;
        let Some((_, id)) = entries.get(path) else {
            return Ok(None);
        };
        let mut git = self.reading();
        git.args(["cat-file", "blob", id])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = git.spawn().with_context(|| starting(&git))?;
        let mut held = Vec::new();
        if let Some(out) = child.stdout.take() {
            out.take(most.saturating_add(1)).read_to_end(&mut held)?;
        }
        if held.len() as u64 > most {
            let _ = child.kill();
            let _ = child.wait();
            bail!("it is too long to show here");
        }
        if !child.wait()?.success() {
            bail!("its snapshot is no longer whole");
        }
        Ok(Some(held))
    }

    /// How the files `paths` differ from the snapshot `from` to `to`, as
    /// Git writes a patch: its whole lines within `most` bytes, and whether
    /// that is all of it.
    pub(super) fn patch(
        &self,
        (from, to): (&str, &str),
        paths: &[&Path],
        most: u64,
    ) -> Result<(String, bool)> {
        named(from)?;
        named(to)?;
        // Naming no file would ask Git for every one.
        if paths.is_empty() {
            return Ok((String::new(), true));
        }
        let mut git = self.reading();
        // ⚠ A name is a file's and no pattern, and nothing the folder's
        // settings name is run to compare two files.
        git.args(["--literal-pathspecs", "diff-tree", "-r", "-p"])
            .args(["--no-renames", "--no-ext-diff", "--no-textconv"])
            .args(["--no-color", from, to, "--"])
            .args(paths)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = git.spawn().with_context(|| starting(&git))?;
        let mut held = Vec::new();
        if let Some(out) = child.stdout.take() {
            out.take(most.saturating_add(1)).read_to_end(&mut held)?;
        }
        let whole = held.len() as u64 <= most;
        if whole {
            let done = child.wait_with_output()?;
            if !done.status.success() {
                return Err(failed(&done.stderr));
            }
        } else {
            let _ = child.kill();
            let _ = child.wait();
            held.truncate(usize::try_from(most).unwrap_or(usize::MAX));
            let ends = held.iter().rposition(|byte| *byte == b'\n');
            held.truncate(ends.map_or(0, |at| at + 1));
        }
        Ok((String::from_utf8_lossy(&held).into_owned(), whole))
    }

    /// Puts each of `paths` back as the snapshot `target` has it: written as
    /// it was there, or deleted where `target` has no such file. Returns the
    /// ones left as they are, each with why. ⚠ No other file is touched,
    /// nothing is written or deleted through a link, or where a folder is,
    /// and no file is lost that `kept`, the snapshot taken just before,
    /// does not hold: what is put back can then be taken back.
    pub(super) fn put_back(
        &self,
        target: &str,
        kept: &str,
        paths: &[PathBuf],
    ) -> Result<Vec<(PathBuf, String)>> {
        let entries = self.entries(target)?;
        let kept = self.entries(kept)?;
        let mut left = Vec::new();
        // Deletions first: one may empty the folder a file is to stand in
        // place of.
        for path in paths.iter().filter(|path| !entries.contains_key(*path)) {
            if let Err(why) = self.delete(path, kept.contains_key(path)) {
                left.push((path.clone(), format!("{why:#}")));
            }
        }
        for path in paths {
            if let Some((mode, id)) = entries.get(path)
                && let Err(why) = self.write(path, *mode, id, kept.contains_key(path))
            {
                left.push((path.clone(), format!("{why:#}")));
            }
        }
        Ok(left)
    }

    /// Why the file `path` cannot be put back as things stand, nothing
    /// when it can: what is there is `kept`, held by the snapshot just
    /// taken, or left. ⚠ Checked before a file is written or deleted.
    fn standing(&self, path: &Path, kept: bool) -> Result<()> {
        if !self.folder(path, false)? {
            return Ok(());
        }
        match self.cwd.join(path).symlink_metadata() {
            Ok(found) if found.is_dir() => bail!("a folder is there now"),
            Ok(_) if !kept => bail!(UNKEPT),
            Ok(_) => Ok(()),
            Err(gone) if gone.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(why) => Err(why.into()),
        }
    }

    /// Writes the file `path` as the store holds it under `id`, with
    /// `mode`: whole beside it first, then in its place, so a failure
    /// leaves what was there.
    fn write(&self, path: &Path, mode: u32, id: &str, kept: bool) -> Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        self.standing(path, kept)?;
        self.folder(path, true)?;
        let leaf = self.cwd.join(path);
        let found = leaf.symlink_metadata().ok();
        let unfinished = format!(
            "{UNFINISHED}{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let unfinished = leaf.with_file_name(unfinished);
        let written = self
            .fill(&unfinished, found.as_ref(), mode, id)
            .and_then(|()| Ok(std::fs::rename(&unfinished, &leaf)?));
        if written.is_err() {
            let _ = std::fs::remove_file(&unfinished);
        }
        written
    }

    /// Makes `unfinished` what the store holds under `id`: a link for the
    /// mode of one, else a file, which can be run if `mode` says so. A file
    /// `found` in its place keeps who may read and write it.
    fn fill(
        &self,
        unfinished: &Path,
        found: Option<&std::fs::Metadata>,
        mode: u32,
        id: &str,
    ) -> Result<()> {
        if mode == 0o120_000 {
            let to = run(self.ours().args(["cat-file", "blob", id]), None)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(
                <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(&to),
                unfinished,
            )?;
            #[cfg(not(unix))]
            bail!(
                "a link to {} cannot be made here",
                String::from_utf8_lossy(&to)
            );
            #[cfg(unix)]
            return Ok(());
        }
        let runs = mode & 0o111 != 0;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, if runs { 0o777 } else { 0o666 });
        let file = options.open(unfinished)?;
        #[cfg(unix)]
        if let Some(found) = found.filter(|found| found.is_file()) {
            use std::os::unix::fs::PermissionsExt;
            let kept = found.permissions().mode() & 0o777;
            // Whoever may read a file that runs may run it, as Git has it.
            let kept = if runs {
                kept | ((kept & 0o444) >> 2)
            } else {
                kept & !0o111
            };
            file.set_permissions(std::fs::Permissions::from_mode(kept))?;
        }
        #[cfg(not(unix))]
        let _ = found;
        let mut git = self.ours();
        git.args(["cat-file", "blob", id])
            .stdout(file)
            .stderr(Stdio::null());
        let done = git.status().with_context(|| starting(&git))?;
        if !done.success() {
            bail!("its snapshot is no longer whole");
        }
        Ok(())
    }

    /// Deletes the file `path`, and each folder that leaves empty.
    fn delete(&self, path: &Path, kept: bool) -> Result<()> {
        self.standing(path, kept)?;
        match std::fs::remove_file(self.cwd.join(path)) {
            Err(gone) if gone.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            done => done?,
        }
        let mut folder = above(path);
        while let Some(emptied) = folder {
            if std::fs::remove_dir(self.cwd.join(emptied)).is_err() {
                break;
            }
            folder = above(emptied);
        }
        Ok(())
    }

    /// Checks the folders `path` is in, each a folder and no link, making
    /// one that is missing if `make`: whether they are all there.
    fn folder(&self, path: &Path, make: bool) -> Result<bool> {
        if !downward(path) {
            bail!("it is outside this folder");
        }
        let mut folder = self.cwd.clone();
        for part in above(path).into_iter().flat_map(Path::components) {
            folder.push(part);
            match folder.symlink_metadata() {
                Ok(found) if found.is_dir() => {}
                Ok(_) => bail!("the folder it was in is no folder now"),
                Err(gone) if gone.kind() == std::io::ErrorKind::NotFound && make => {
                    std::fs::create_dir(&folder)?;
                }
                Err(gone) if gone.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(why) => return Err(why.into()),
            }
        }
        Ok(true)
    }
}

/// Every file and link under `folder`, each from it as `under` and its name,
/// into `found`: no folder is entered through a link, and none that is a
/// repository's own.
fn files_under(folder: &Path, under: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let path = under.join(&name);
        if entry.file_type()?.is_dir() {
            files_under(&entry.path(), &path, found)?;
        } else {
            found.push(path);
        }
    }
    Ok(())
}

/// What Git's `name`, from the top of a checkout, is from the folder
/// `within` of it: none when it is not in that folder.
fn under<'a>(within: &Path, name: &'a [u8]) -> Option<&'a [u8]> {
    let folder = within.as_os_str().as_encoded_bytes();
    if folder.is_empty() {
        return Some(name);
    }
    name.strip_prefix(folder)?.strip_prefix(b"/")
}

/// The folder the store `dir` is kept in, from `cwd`, when it is inside
/// it: the empty path when it is `cwd` itself, so nothing there is covered.
fn own(dir: &Path, cwd: &Path) -> Option<PathBuf> {
    let kept = dir.parent()?.canonicalize().ok()?;
    let cwd = cwd.canonicalize().ok()?;
    kept.strip_prefix(&cwd).ok().map(Path::to_owned)
}

/// The folder `path` is in, when that is not the chat's own.
fn above(path: &Path) -> Option<&Path> {
    path.parent().filter(|above| !above.as_os_str().is_empty())
}

/// `program`, Git or what starts it, in `cwd`, told nothing of the person's
/// settings.
pub(crate) fn sealed(program: impl AsRef<OsStr>, cwd: impl AsRef<Path>) -> Command {
    let mut git = Command::new(program);
    git.current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null());
    git
}

/// Git on the developer's repository at `cwd`, to read it: its settings and
/// the person's, from `environment`, decide what is ignored. ⚠ It starts no hook
/// or monitor and takes no lock there, but `status` runs a filter they name.
pub(crate) fn theirs(cwd: impl AsRef<Path>, environment: &[(&str, OsString)]) -> Command {
    let mut git = Command::new(GIT);
    git.args(["-c", "core.fsmonitor=false"])
        .args(["-c", "core.hooksPath=/dev/null"])
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .envs(environment.iter().map(|(key, value)| (*key, value)))
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null());
    git
}

/// [`theirs`] listing the files in the folder, each name ended with a zero
/// byte: those tracked, and those untracked that no ignore rule leaves out.
pub(crate) fn listing(cwd: impl AsRef<Path>, environment: &[(&str, OsString)]) -> Command {
    let mut git = theirs(cwd, environment);
    git.args([
        "ls-files",
        "--cached",
        "--others",
        "--exclude-standard",
        "--deduplicate",
        "-z",
        "--",
        ".",
    ]);
    git
}

/// Why `git` could not be started, naming what was.
fn starting(git: &Command) -> String {
    format!("starting {}", Path::new(git.get_program()).display())
}

/// Runs `git`, given `input` if any, and returns what it printed: an error
/// with its first line of complaint when it fails.
pub(super) fn run(git: &mut Command, input: Option<&[u8]>) -> Result<Vec<u8>> {
    git.stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        git.stdin(Stdio::piped());
    }
    let mut child = git.spawn().with_context(|| starting(git))?;
    let stdin = child.stdin.take();
    let done = std::thread::scope(|scope| {
        // Written beside the read, so neither side waits on a full pipe.
        if let (Some(mut stdin), Some(input)) = (stdin, input) {
            scope.spawn(move || {
                let _ = stdin.write_all(input);
            });
        }
        child.wait_with_output()
    })?;
    if !done.status.success() {
        // How a Git that reads a run's checkout ends when it is stopped
        // for taking longer than it is given.
        if done.status.code() == Some(TOOK_TOO_LONG) && done.stderr.is_empty() {
            bail!("git: it took longer than it is given");
        }
        return Err(failed(&done.stderr));
    }
    Ok(done.stdout)
}

/// The status of a command that `timeout` stopped.
const TOOK_TOO_LONG: i32 = 124;

/// Why Git failed, from what it `said`: its first line of complaint.
fn failed(said: &[u8]) -> anyhow::Error {
    let said = String::from_utf8_lossy(said);
    let why: String = said
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect();
    anyhow::anyhow!("git: {}", printable(&why))
}

/// A row Git printed as `<head><TAB><name>`, split at its tab.
fn tabbed(row: &[u8]) -> Option<(&[u8], &[u8])> {
    let at = row.iter().position(|byte| *byte == b'\t')?;
    Some((row.get(..at)?, row.get(at + 1..)?))
}

/// The names in a list Git ended each with a zero byte.
pub(crate) fn names(listed: &[u8]) -> impl Iterator<Item = &[u8]> {
    listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
}

/// `names`, each ended with a zero byte, as Git reads a list.
fn joined<'a>(names: impl Iterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut list = Vec::new();
    for name in names {
        list.extend_from_slice(name);
        list.push(0);
    }
    list
}

/// Whether a file named `name` may hold a secret, which no snapshot or
/// review copy takes: `.env*` and `credentials.json`.
pub(crate) fn secret(name: &[u8]) -> bool {
    name.starts_with(b".env") || name == b"credentials.json"
}

/// Whether a snapshot covers the file `name`. ⚠ Never a [`secret`] one.
fn covered(name: &[u8]) -> bool {
    name.split(|byte| *byte == b'/')
        .all(|part| !secret(part) && !part.starts_with(UNFINISHED.as_bytes()))
}

/// Whether `path` only goes down: no root, `.` or `..` in it.
pub(crate) fn downward(path: &Path) -> bool {
    path.components()
        .all(|part| matches!(part, Component::Normal(_)))
}

/// What Git `said` as a path.
#[cfg_attr(
    unix,
    expect(
        clippy::unnecessary_wraps,
        reason = "off Unix, what is no text is no path"
    )
)]
fn path(said: &[u8]) -> Option<PathBuf> {
    #[cfg(unix)]
    let path = PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(said));
    #[cfg(not(unix))]
    let path = PathBuf::from(std::str::from_utf8(said).ok()?);
    Some(path)
}

/// `folder` as the one entry of the list Git takes of other folders of
/// objects. ⚠ Quoted as Git reads one: a colon in its path would end it.
fn alternate(folder: &Path) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
        let mut quoted = vec![b'"'];
        for byte in folder.as_os_str().as_bytes() {
            if matches!(byte, b'"' | b'\\') {
                quoted.push(b'\\');
            }
            quoted.push(*byte);
        }
        quoted.push(b'"');
        OsString::from_vec(quoted)
    }
    #[cfg(not(unix))]
    folder.as_os_str().to_owned()
}

/// The path Git's `name` is, when it stays inside the folder it is from.
fn path_of(name: &[u8]) -> Option<PathBuf> {
    let path = path(name)?;
    (downward(&path) && !name.is_empty()).then_some(path)
}

/// The object Git printed the id of.
fn object(said: &[u8]) -> Result<String> {
    let id = String::from_utf8_lossy(said.trim_ascii()).into_owned();
    named(&id)?;
    Ok(id)
}

/// What `git` prints on a line, without the newline that ends it: no part
/// of a path.
fn line(git: &mut Command) -> Result<Vec<u8>> {
    let mut said = run(git, None)?;
    if said.last() == Some(&b'\n') {
        said.pop();
    }
    Ok(said)
}

/// The path `git` prints on a line: none for an empty one.
fn said(git: &mut Command) -> Result<Option<PathBuf>> {
    Ok(path(&line(git)?).filter(|path| !path.as_os_str().is_empty()))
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

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    /// A folder of a test's own, with a checkout in it and a home for the
    /// person's Git settings, deleted when the test ends.
    struct World(PathBuf);

    impl Drop for World {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl World {
        fn new() -> Self {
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

        fn work(&self) -> PathBuf {
            self.0.join("work")
        }

        fn environment(&self) -> Vec<(&'static str, OsString)> {
            vec![
                ("HOME", self.0.join("home").into_os_string()),
                ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ]
        }

        /// The person's own Git in the checkout, and what it printed.
        fn git(&self, args: &[&str]) -> String {
            self.git_in(&self.work(), args)
        }

        /// The same in `dir`, another checkout of the person's.
        fn git_in(&self, dir: &Path, args: &[&str]) -> String {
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

        fn store(&self) -> Store {
            Store::open(&self.0.join("store"), &self.work(), &self.environment()).unwrap()
        }

        /// A store for one look at the folder `cwd`, kept under `name`.
        fn beside(&self, name: &str, cwd: &Path) -> Store {
            Store::open_beside(&self.0.join(name), cwd, &self.environment()).unwrap()
        }

        fn write(&self, path: &str, held: &[u8]) {
            let path = self.work().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, held).unwrap();
        }

        fn read(&self, path: &str) -> Vec<u8> {
            std::fs::read(self.work().join(path)).unwrap()
        }

        fn mode(&self, path: &str) -> u32 {
            let found = self.work().join(path).symlink_metadata().unwrap();
            found.permissions().mode() & 0o777
        }

        fn chmod(&self, path: &str, mode: u32) {
            let path = self.work().join(path);
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        }

        /// A run's own folder under `name`, with a checkout of the person's
        /// repository as a run is given one, and what `store` is for the
        /// folder `within` of it, read by Git itself where they are: that,
        /// and the checkout.
        fn run(&self, name: &str, store: &Store, within: &str) -> (Store, PathBuf) {
            let (own, tree) = (
                self.0.join(name).join("own"),
                self.0.join(name).join("tree"),
            );
            std::fs::create_dir_all(&own).unwrap();
            let top = store.whereabouts().unwrap().0;
            let made = ["clone", "--quiet", "--no-local", "--template="];
            let places = [top.to_str().unwrap(), tree.to_str().unwrap()];
            self.git_in(&self.0, &[made.as_slice(), places.as_slice()].concat());
            std::fs::write(own.join(RULES), store.rules().unwrap()).unwrap();
            let view = View {
                start: vec![GIT.into()],
                store: store.dir.clone(),
                work: tree.clone(),
                own: own.clone(),
            };
            let run = Store::apart(&store.dir, &tree, Path::new(within), &own, view).unwrap();
            (run, tree)
        }
    }

    /// How the files differ from the snapshot `from` to `to`, a line each.
    fn differing(store: &Store, from: &str, to: &str) -> Vec<String> {
        let changes = store.changes(from, to).unwrap();
        let line = |change: &Change| format!("{:?} {}", change.how, change.path.display());
        changes.iter().map(line).collect()
    }

    /// The files a snapshot holds, by path.
    fn held(store: &Store, tree: &str) -> Vec<String> {
        let entries = store.entries(tree).unwrap();
        entries
            .keys()
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    }

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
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
        // And what a putting back that was stopped left half written.
        world.write(&format!("dir/{UNFINISHED}1-0"), b"half\n");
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
        let tree = store.take(&mut || ()).unwrap();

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
        assert_eq!(store.take(&mut || ()).unwrap(), tree);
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
        let first = store.take(&mut || ()).unwrap();
        world.write("edit.txt", b"a\nB\nc\nd\n");
        std::fs::remove_file(world.work().join("gone.txt")).unwrap();
        world.write("moved.txt", b"going\n");
        world.write("made/new.txt", b"x\ny\n");
        world.write("bin.dat", b"\x00\x01\x03\x04");
        world.chmod("run.sh", 0o755);
        let second = store.take(&mut || ()).unwrap();
        let change = |how, path: &str, lines| Change {
            how,
            path: PathBuf::from(path),
            lines,
        };
        assert_eq!(
            store.changes(&first, &second).unwrap(),
            [
                change(How::Changed, "bin.dat", None),
                change(How::Changed, "edit.txt", Some((2, 1))),
                change(How::Deleted, "gone.txt", Some((0, 1))),
                change(How::Added, "made/new.txt", Some((2, 0))),
                change(How::Added, "moved.txt", Some((1, 0))),
                change(How::Changed, "run.sh", Some((0, 0))),
            ]
        );
        assert_eq!(store.changes(&first, &first).unwrap(), []);
        assert!(store.changes(&first, "HEAD").is_err());
        assert!(store.changes("--output=/tmp/x", &first).is_err());
    }

    /// A patch tells how the files named differ, a name being a file's and
    /// no pattern, and one longer than asked for is cut after a whole line.
    #[test]
    fn a_patch_tells_the_files_named_and_is_cut_after_a_whole_line() {
        let world = World::new();
        world.write("a.txt", b"one\ntwo\n");
        world.write("b.txt", b"x\n");
        world.write("*.txt", b"star\n");
        let store = world.store();
        let first = store.take(&mut || ()).unwrap();
        world.write("a.txt", b"one\n2\n");
        world.write("b.txt", b"y\n");
        world.write("*.txt", b"STAR\n");
        let second = store.take(&mut || ()).unwrap();
        let trees = (first.as_str(), second.as_str());
        let one = [Path::new("a.txt")];
        let (all, whole) = store.patch(trees, &one, 10_000).unwrap();
        assert!(whole);
        // Its `index` line names the two files by ids that say nothing here.
        let told: Vec<&str> = all.lines().filter(|l| !l.starts_with("index ")).collect();
        assert_eq!(
            told,
            [
                "diff --git a/a.txt b/a.txt",
                "--- a/a.txt",
                "+++ b/a.txt",
                "@@ -1,2 +1,2 @@",
                " one",
                "-two",
                "+2"
            ]
        );
        let (starred, _) = store.patch(trees, &[Path::new("*.txt")], 10_000).unwrap();
        assert!(starred.contains("+STAR"), "{starred}");
        assert!(
            !starred.contains("a.txt") && !starred.contains("+y"),
            "{starred}"
        );
        assert_eq!(
            store.patch(trees, &[], 10_000).unwrap(),
            (String::new(), true)
        );
        let size = all.len() as u64;
        assert_eq!(store.patch(trees, &one, size).unwrap(), (all.clone(), true));
        let (cut, whole) = store.patch(trees, &one, size - 1).unwrap();
        assert!(!whole);
        assert_eq!(cut, all.strip_suffix("+2\n").unwrap());
        assert_eq!(
            store.patch(trees, &one, 30).unwrap(),
            ("diff --git a/a.txt b/a.txt\n".to_owned(), false)
        );
        assert_eq!(store.patch(trees, &one, 5).unwrap(), (String::new(), false));
        assert!(store.patch((&first, "HEAD"), &one, 10_000).is_err());
        assert!(
            store
                .patch(("--output=/tmp/x", &first), &one, 10_000)
                .is_err()
        );
        let gone = "1".repeat(40);
        let why = store.patch((&first, &gone), &one, 10_000).unwrap_err();
        assert_eq!(why.to_string(), format!("git: fatal: bad object {gone}"));
    }

    /// Files are put back as a snapshot has them: what they held, whether
    /// they run, a link as a link, a deleted file made again and a new one
    /// deleted with the folders it leaves empty. A file not named is left.
    #[test]
    fn files_are_put_back_as_a_snapshot_has_them() {
        let world = World::new();
        world.write("keep.txt", b"kept\n");
        world.write("edit.txt", b"private\n");
        world.chmod("edit.txt", 0o600);
        world.write("d/only/gone.txt", b"going\n");
        world.write("run.sh", b"#!/bin/sh\n");
        world.chmod("run.sh", 0o755);
        symlink("keep.txt", world.work().join("link")).unwrap();
        let store = world.store();
        let first = store.take(&mut || ()).unwrap();

        world.write("edit.txt", b"changed\n");
        std::fs::remove_dir_all(world.work().join("d")).unwrap();
        world.write("made/deep/new.txt", b"new\n");
        world.write("run.sh", b"#!/bin/sh\nexit 1\n");
        world.chmod("run.sh", 0o644);
        std::fs::remove_file(world.work().join("link")).unwrap();
        world.write("link", b"a file now\n");
        world.write("other.txt", b"the person's own\n");
        let second = store.take(&mut || ()).unwrap();

        let changed = store.changes(&second, &first).unwrap();
        let back: Vec<PathBuf> = changed
            .iter()
            .map(|change| change.path.clone())
            .filter(|path| path != Path::new("other.txt"))
            .collect();
        assert_eq!(back.len(), 5, "{changed:?}");
        assert_eq!(store.put_back(&first, &second, &back).unwrap(), []);

        assert_eq!(world.read("edit.txt"), b"private\n");
        assert_eq!(world.mode("edit.txt"), 0o600);
        assert_eq!(world.read("d/only/gone.txt"), b"going\n");
        assert!(!world.work().join("made").exists());
        assert_eq!(world.read("run.sh"), b"#!/bin/sh\n");
        assert_eq!(world.mode("run.sh") & 0o111, 0o111);
        let link = world.work().join("link");
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_link(link).unwrap(), Path::new("keep.txt"));
        assert_eq!(world.read("other.txt"), b"the person's own\n");
        let third = store.take(&mut || ()).unwrap();
        let left = store.changes(&first, &third).unwrap();
        assert_eq!(left.len(), 1, "{left:?}");
        assert_eq!(left.first().unwrap().path, Path::new("other.txt"));
        // Nothing is left over from the writing.
        let names: Vec<_> = std::fs::read_dir(world.work())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with(UNFINISHED))
            .collect();
        assert_eq!(names, Vec::<String>::new());
    }

    /// Nothing is written or deleted through a link that stands where a
    /// folder was, nor over a folder that stands where a file was: each is
    /// left, with why, and the rest are put back.
    #[test]
    fn nothing_is_put_back_through_a_link_or_over_a_folder() {
        let world = World::new();
        world.write("d/f.txt", b"inside\n");
        world.write("g.txt", b"g\n");
        world.write("h/i.txt", b"i\n");
        let store = world.store();
        let first = store.take(&mut || ()).unwrap();

        let outside = world.0.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("f.txt"), b"theirs\n").unwrap();
        std::fs::write(outside.join("new.txt"), b"theirs too\n").unwrap();
        std::fs::remove_dir_all(world.work().join("d")).unwrap();
        symlink(&outside, world.work().join("d")).unwrap();
        std::fs::remove_file(world.work().join("g.txt")).unwrap();
        world.write("g.txt/mine", b"mine\n");
        std::fs::remove_dir_all(world.work().join("h")).unwrap();
        let now = store.take(&mut || ()).unwrap();

        let asked = paths(&["d/f.txt", "d/new.txt", "g.txt", "h/i.txt", "../up.txt"]);
        // What would be left is told beforehand as it is found after.
        let foretold = store.refused(&now, asked.iter().map(PathBuf::as_path));
        let left = store.put_back(&first, &now, &asked).unwrap();
        assert_eq!(foretold.unwrap(), left.iter().cloned().collect());
        let left: Vec<(String, String)> = left
            .into_iter()
            .map(|(path, why)| (path.to_string_lossy().into_owned(), why))
            .collect();
        let no_folder = "the folder it was in is no folder now".to_owned();
        assert_eq!(
            left,
            [
                ("d/new.txt".to_owned(), no_folder.clone()),
                (
                    "../up.txt".to_owned(),
                    "it is outside this folder".to_owned()
                ),
                ("d/f.txt".to_owned(), no_folder),
                ("g.txt".to_owned(), "a folder is there now".to_owned()),
            ]
        );
        assert_eq!(std::fs::read(outside.join("f.txt")).unwrap(), b"theirs\n");
        assert_eq!(
            std::fs::read(outside.join("new.txt")).unwrap(),
            b"theirs too\n"
        );
        assert_eq!(world.read("g.txt/mine"), b"mine\n");
        assert_eq!(world.read("h/i.txt"), b"i\n");
        // A link that stands for a folder hides what is behind it from a snapshot too.
        let second = store.take(&mut || ()).unwrap();
        assert_eq!(held(&store, &second), ["d", "g.txt/mine", "h/i.txt"]);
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
        let first = store.take(&mut || ()).unwrap();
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
        let second = store.take(&mut || ()).unwrap();
        assert_eq!(held(&store, &second), ["a", "d", "keep.txt"]);
        let entries = store.entries(&second).unwrap();
        let modes: Vec<u32> = entries.values().map(|(mode, _)| *mode).collect();
        assert_eq!(modes, [0o120_000, 0o120_000, 0o100_644]);
    }

    /// A file put back keeps who may read and write what was found in its
    /// place: one that runs can be run by whoever may read it and no one
    /// else, and one that does not run is run by no one.
    #[test]
    fn a_file_put_back_runs_for_those_who_may_read_it_or_for_no_one() {
        let world = World::new();
        world.write("mine.sh", b"#!/bin/sh\n");
        world.chmod("mine.sh", 0o700);
        world.write("plain.txt", b"plain\n");
        let store = world.store();
        let first = store.take(&mut || ()).unwrap();
        world.write("mine.sh", b"#!/bin/sh\nexit 1\n");
        world.chmod("mine.sh", 0o600);
        world.write("plain.txt", b"changed\n");
        world.chmod("plain.txt", 0o755);
        let second = store.take(&mut || ()).unwrap();
        let back = paths(&["mine.sh", "plain.txt"]);
        assert_eq!(store.put_back(&first, &second, &back).unwrap(), []);
        assert_eq!(world.read("mine.sh"), b"#!/bin/sh\n");
        assert_eq!(world.mode("mine.sh"), 0o700);
        assert_eq!(world.read("plain.txt"), b"plain\n");
        assert_eq!(world.mode("plain.txt"), 0o644);
    }

    /// A file the store no longer holds whole is neither shown nor put
    /// back: what is there stays as it is, with nothing left beside it, and
    /// the other files are put back.
    #[test]
    fn a_file_the_store_no_longer_holds_whole_is_left_as_it_is() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        world.write("b.txt", b"one b\n");
        let store = world.store();
        let first = store.take(&mut || ()).unwrap();
        world.write("a.txt", b"two\n");
        world.write("b.txt", b"two b\n");
        let second = store.take(&mut || ()).unwrap();
        let mut entries = store.entries(&first).unwrap();
        let (_, id) = entries.remove(Path::new("a.txt")).unwrap();
        let (folder, file) = id.split_at(2);
        let objects = world.0.join("store").join("objects");
        std::fs::remove_file(objects.join(folder).join(file)).unwrap();

        let why = "its snapshot is no longer whole".to_owned();
        let read = store.read(&first, Path::new("a.txt"), 1024);
        assert_eq!(format!("{:#}", read.unwrap_err()), why);
        let back = paths(&["a.txt", "b.txt"]);
        let left = store.put_back(&first, &second, &back).unwrap();
        assert_eq!(left, [(PathBuf::from("a.txt"), why)]);
        assert_eq!(world.read("a.txt"), b"two\n");
        assert_eq!(world.read("b.txt"), b"one b\n");
        let mut names: Vec<_> = std::fs::read_dir(world.work())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, [".git", "a.txt", "b.txt"]);
    }

    /// Names and bytes are kept as they are: no name is read as an option
    /// or split at a space or a line's end, and no line ending or filter the
    /// folder's attributes name changes what a file holds.
    #[test]
    fn odd_names_and_bytes_are_kept_as_they_are() {
        let world = World::new();
        let mut names = vec![
            "a b.txt".to_owned(),
            "-dash".to_owned(),
            "--output=x".to_owned(),
            "new\nline".to_owned(),
            "tab\there".to_owned(),
            "ünï.txt".to_owned(),
            ".hidden".to_owned(),
            "f.x".to_owned(),
        ];
        world.write(
            ".gitattributes",
            b"* text=auto eol=lf\n*.x filter=missing\n",
        );
        for name in &names {
            world.write(name, b"one\r\ntwo\r\n");
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let name = std::ffi::OsStr::from_bytes(b"caf\xe9");
            std::fs::write(world.work().join(name), b"one\r\ntwo\r\n").unwrap();
        }
        names.push(".gitattributes".to_owned());
        let store = world.store();
        let first = store.take(&mut || ()).unwrap();
        let all = store.entries(&first).unwrap();
        assert_eq!(
            all.len(),
            names.len() + usize::from(cfg!(target_os = "linux"))
        );
        for name in &names[..8] {
            let read = store.read(&first, Path::new(name), 64).unwrap();
            assert_eq!(read.unwrap(), b"one\r\ntwo\r\n", "{name:?}");
        }

        let every: Vec<PathBuf> = all.keys().cloned().collect();
        for path in every.iter().skip(1).step_by(2) {
            std::fs::remove_file(world.work().join(path)).unwrap();
        }
        for path in every.iter().step_by(2) {
            std::fs::write(world.work().join(path), b"changed\n").unwrap();
        }
        let second = store.take(&mut || ()).unwrap();
        assert_eq!(store.changes(&first, &second).unwrap().len(), every.len());
        assert_eq!(store.put_back(&first, &second, &every).unwrap(), []);
        assert_eq!(store.take(&mut || ()).unwrap(), first);
        for name in &names[..8] {
            assert_eq!(world.read(name), b"one\r\ntwo\r\n", "{name:?}");
        }
        assert!(store.read(&first, Path::new("a b.txt"), 4).is_err());
    }

    /// A folder and a file can trade places between two snapshots, and are
    /// put back as they were.
    #[test]
    fn a_folder_and_a_file_can_trade_places() {
        let world = World::new();
        world.write("x", b"a file\n");
        world.write("y/z", b"in a folder\n");
        let store = world.store();
        let first = store.take(&mut || ()).unwrap();
        std::fs::remove_file(world.work().join("x")).unwrap();
        world.write("x/inner", b"now in a folder\n");
        std::fs::remove_dir_all(world.work().join("y")).unwrap();
        world.write("y", b"now a file\n");
        let second = store.take(&mut || ()).unwrap();
        assert_eq!(held(&store, &second), ["x/inner", "y"]);
        let back: Vec<PathBuf> = store
            .changes(&second, &first)
            .unwrap()
            .into_iter()
            .map(|change| change.path)
            .collect();
        assert_eq!(back, paths(&["x", "x/inner", "y", "y/z"]));
        assert_eq!(store.put_back(&first, &second, &back).unwrap(), []);
        assert_eq!(world.read("x"), b"a file\n");
        assert_eq!(world.read("y/z"), b"in a folder\n");
        assert_eq!(store.take(&mut || ()).unwrap(), first);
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
        let sub = world.work().join("sub");
        let store = Store::open(&world.0.join("store"), &sub, &world.environment()).unwrap();
        let tree = store.take(&mut || ()).unwrap();
        assert_eq!(held(&store, &tree), ["in.txt", "plain/y.txt"]);
    }

    /// The last commit's files are read as a snapshot would hold them, what
    /// may hold a secret left out, and what differs from them is told. ⚠
    /// Reading them writes nothing in the person's repository, and marks
    /// nothing there as used.
    #[test]
    fn the_last_commits_files_are_read_and_the_repository_is_left_as_it_was() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        world.write("dir/deep/f.txt", b"deep\n");
        world.git(&["add", "."]);
        world.git(&["commit", "--quiet", "-m", "first"]);
        // The second commit adds only what no snapshot covers: without
        // that, its files are the first one's, which the repository holds.
        world.write(".env.example", b"KEY=synthetic\n");
        world.write("dir/credentials.json", b"{}\n");
        world.git(&["add", "--force", "."]);
        world.git(&["commit", "--quiet", "-m", "second"]);
        let kept = listing(&world.work().join(".git"));

        let mut store = world.beside("store", &world.work());
        let committed = store.committed().unwrap();
        assert_eq!(held(&store, &committed), ["a.txt", "dir/deep/f.txt"]);
        // With nothing changed since, the working files are that snapshot.
        assert_eq!(store.take(&mut || ()).unwrap(), committed);

        world.write("a.txt", b"one\ntwo\n");
        world.write("new.txt", b"new\n");
        std::fs::remove_file(world.work().join("dir/deep/f.txt")).unwrap();
        let now = store.take(&mut || ()).unwrap();
        let change = |how, path: &str, lines| Change {
            how,
            path: PathBuf::from(path),
            lines: Some(lines),
        };
        assert_eq!(
            store.changes(&committed, &now).unwrap(),
            [
                change(How::Changed, "a.txt", (1, 0)),
                change(How::Deleted, "dir/deep/f.txt", (0, 1)),
                change(How::Added, "new.txt", (1, 0)),
            ]
        );
        let read = |tree: &str| store.read(tree, Path::new("a.txt"), 1024).unwrap();
        assert_eq!(read(&committed).unwrap(), b"one\n");
        assert_eq!(read(&now).unwrap(), b"one\ntwo\n");
        let files = [Path::new("a.txt"), Path::new("dir/deep/f.txt")];
        let (patch, whole) = store.patch((&committed, &now), &files, 4096).unwrap();
        assert!(whole);
        assert!(patch.contains("\n+two\n"), "{patch}");
        assert!(patch.contains("\n-deep\n"), "{patch}");
        assert_eq!(listing(&world.work().join(".git")), kept);
    }

    /// From a folder below the top, the last commit is read from that
    /// folder down, and a repository inside it is no file of this one's.
    #[test]
    fn the_last_commit_is_read_from_the_folder_down() {
        let world = World::new();
        world.write("top.txt", b"above\n");
        world.write("sub/in.txt", b"inside\n");
        world.write("sub/deep/f.txt", b"deep\n");
        world.write("sub/nested/theirs.txt", b"another repository's\n");
        let nested = world.work().join("sub").join("nested");
        world.git_in(&nested, &["init", "--quiet"]);
        world.git_in(&nested, &["add", "."]);
        world.git_in(&nested, &["commit", "--quiet", "-m", "theirs"]);
        world.git(&["add", "."]);
        world.git(&["commit", "--quiet", "-m", "first"]);
        // The commit holds the repository inside as a link to it.
        assert!(world.git(&["ls-files", "--stage"]).contains("160000 "));

        let sub = world.work().join("sub");
        let mut store = world.beside("store", &sub);
        let committed = store.committed().unwrap();
        assert_eq!(held(&store, &committed), ["deep/f.txt", "in.txt"]);
        assert_eq!(store.take(&mut || ()).unwrap(), committed);
    }

    /// A folder no commit holds has none of its files in the last one:
    /// before the first commit, where the last one has no such folder, and
    /// where it has a file by the folder's name.
    #[test]
    fn a_folder_no_commit_holds_has_no_files_in_the_last_one() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        let mut store = world.beside("unborn", &world.work());
        let committed = store.committed().unwrap();
        assert!(held(&store, &committed).is_empty());
        let now = store.take(&mut || ()).unwrap();
        let added: Vec<Change> = store.changes(&committed, &now).unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].how, How::Added);

        world.write("sub", b"a file, for now\n");
        world.git(&["add", "."]);
        world.git(&["commit", "--quiet", "-m", "first"]);
        std::fs::remove_file(world.work().join("sub")).unwrap();
        world.write("sub/in.txt", b"inside\n");
        world.write("other/in.txt", b"inside\n");
        for folder in ["sub", "other"] {
            let mut store = world.beside(folder, &world.work().join(folder));
            let committed = store.committed().unwrap();
            assert!(held(&store, &committed).is_empty(), "{folder}");
            let now = store.take(&mut || ()).unwrap();
            assert_eq!(held(&store, &now), ["in.txt"], "{folder}");
        }
    }

    /// A repository whose path Git would split in a list, and one that
    /// names its files at greater length, are read as any other.
    #[test]
    fn a_repository_at_an_odd_path_or_of_longer_names_is_read() {
        let world = World::new();
        for (folder, names) in [("od:d \"pa\\th\"", "sha1"), ("longer", "sha256")] {
            let work = world.0.join(folder);
            std::fs::create_dir(&work).unwrap();
            let names = format!("--object-format={names}");
            world.git_in(&work, &["init", "--quiet", &names]);
            std::fs::write(work.join("a.txt"), "one\n").unwrap();
            world.git_in(&work, &["add", "."]);
            world.git_in(&work, &["commit", "--quiet", "-m", "first"]);
            std::fs::write(work.join("a.txt"), "one\ntwo\n").unwrap();

            let mut store = world.beside(&format!("store of {folder}"), &work);
            let committed = store.committed().unwrap();
            let now = store.take(&mut || ()).unwrap();
            let read = |tree: &str| store.read(tree, Path::new("a.txt"), 1024).unwrap();
            assert_eq!(read(&committed).unwrap(), b"one\n", "{folder}");
            assert_eq!(read(&now).unwrap(), b"one\ntwo\n", "{folder}");
            assert_eq!(store.changes(&committed, &now).unwrap().len(), 1);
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
        let first = world.store().take(&mut || ()).unwrap();
        let store = world.0.join("store");
        assert_eq!(
            std::fs::metadata(&store).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::write(store.join("index.lock"), b"").unwrap();
        world.write("a.txt", b"two\n");
        let second = world.store().take(&mut || ()).unwrap();
        assert_ne!(first, second);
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
        assert_eq!(
            held(&store, &store.take(&mut || ()).unwrap()),
            ["small.txt"]
        );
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
        let first = store.take(&mut || ()).unwrap();
        assert!(!store.empty());
        assert_eq!(held(&store, &first), ["a.txt"]);
        // The record grows and the store has its objects now: the same snapshot.
        world.write("chats/one.jsonl", b"{}\n{}\n");
        assert_eq!(store.take(&mut || ()).unwrap(), first);
        // A chat held in the chats' own folder covers nothing.
        let inside = open("two.files", &world.work().join("chats"));
        assert_eq!(
            held(&inside, &inside.take(&mut || ()).unwrap()),
            Vec::<String>::new()
        );
    }

    /// A file the snapshot taken before putting back does not hold is left
    /// as it is, whether it would be written over or deleted: what was
    /// there could not be had back.
    #[test]
    fn a_file_no_snapshot_holds_now_is_neither_written_over_nor_deleted() {
        let world = World::new();
        world.write("kept.txt", b"kept\n");
        world.write("later.txt", b"first\n");
        let store = world.store();
        let first = store.take(&mut || ()).unwrap();
        world.write("kept.txt", b"changed\n");
        world.write("later.txt", b"changed\n");
        world.write("made.txt", b"made\n");
        let second = store.take(&mut || ()).unwrap();
        // Git is told to pass two of them over: no snapshot from here on holds them.
        world.write(".gitignore", b"later.txt\nmade.txt\n");
        world.write("later.txt", b"the person's, since\n");
        world.write("made.txt", b"the person's too\n");
        let now = store.take(&mut || ()).unwrap();
        assert_eq!(held(&store, &now), [".gitignore", "kept.txt"]);

        let back: Vec<PathBuf> = store
            .changes(&first, &second)
            .unwrap()
            .into_iter()
            .map(|change| change.path)
            .collect();
        assert_eq!(back, paths(&["kept.txt", "later.txt", "made.txt"]));
        let foretold = store.refused(&now, back.iter().map(PathBuf::as_path));
        let left = store.put_back(&first, &now, &back).unwrap();
        assert_eq!(foretold.unwrap(), left.iter().cloned().collect());
        let why = "no snapshot holds what is there now".to_owned();
        assert_eq!(
            left,
            [
                (PathBuf::from("made.txt"), why.clone()),
                (PathBuf::from("later.txt"), why)
            ]
        );
        assert_eq!(world.read("kept.txt"), b"kept\n");
        assert_eq!(world.read("later.txt"), b"the person's, since\n");
        assert_eq!(world.read("made.txt"), b"the person's too\n");
    }

    /// Only a file still there that the snapshot just taken lacks is told
    /// from one deleted: not one gone, one a folder stands in place of, or
    /// one the snapshot holds.
    #[test]
    fn a_file_still_there_that_a_snapshot_lacks_is_told_from_one_deleted() {
        let world = World::new();
        for name in ["kept.txt", "ignored.txt", "gone.txt", "folder"] {
            world.write(name, b"held\n");
        }
        let store = world.store();
        let before = store.take(&mut || ()).unwrap();
        world.write(".git/info/exclude", b"ignored.txt\n");
        std::fs::remove_file(world.work().join("gone.txt")).unwrap();
        std::fs::remove_file(world.work().join("folder")).unwrap();
        world.write("folder/inner.txt", b"inner\n");
        let now = store.take(&mut || ()).unwrap();
        let changes = store.changes(&before, &now).unwrap();
        let deleted: Vec<&Path> = changes
            .iter()
            .filter(|change| change.how == How::Deleted)
            .map(|change| change.path.as_path())
            .collect();
        assert_eq!(deleted, paths(&["folder", "gone.txt", "ignored.txt"]));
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
        let tree = store.take(&mut || ()).unwrap();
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
        let first = other.take(&mut || waits += 1).unwrap();
        assert_eq!(waits, 1);
        world.write("small.txt", b"changed\n");
        assert_ne!(other.take(&mut || waits += 1).unwrap(), first);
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
        let tree = store.take(&mut || ()).unwrap();
        assert_eq!(held(&store, &tree), ["a.txt"]);
        assert!(!marker.exists());
        // The person's own Git does start it: the setting is one that takes effect.
        world.git(&["status"]);
        assert!(marker.exists());
    }

    /// A run's checkout is given the folder as a snapshot has it, uncommitted
    /// work and all, over what the last commit has there; taken again at
    /// once, it is that snapshot, and the chat's own is as it was.
    #[test]
    fn a_runs_checkout_is_laid_out_as_a_snapshot_has_the_folder() {
        let world = World::new();
        world.write(".gitignore", b"*.log\n");
        world.write("a.txt", b"one\n");
        world.write("dir/deep/f.txt", b"deep\n");
        world.write("gone.txt", b"gone\n");
        world.write("kept.log", b"tracked though ignored\n");
        world.write(".env.example", b"EXAMPLE=synthetic\n");
        world.write("swap", b"a file, then a folder\n");
        world.write("turn/x.txt", b"in a folder, then a file\n");
        symlink("a.txt", world.work().join("link")).unwrap();
        world.git(&["add", "--force", "."]);
        world.git(&["commit", "--quiet", "-m", "first"]);
        // Since the commit: changed, new, deleted, traded places, and what
        // no snapshot holds.
        world.write("a.txt", b"one\ntwo\n");
        world.write("new.txt", b"new\n");
        world.chmod("dir/deep/f.txt", 0o755);
        std::fs::remove_file(world.work().join("gone.txt")).unwrap();
        std::fs::remove_file(world.work().join("swap")).unwrap();
        world.write("swap/in.txt", b"inside\n");
        std::fs::remove_dir_all(world.work().join("turn")).unwrap();
        world.write("turn", b"a file now\n");
        world.write("build.log", b"ignored\n");
        world.write(".env", b"KEY=synthetic\n");
        world.write(".env.example", b"EXAMPLE=changed\n");
        let store = world.store();
        let base = store.take(&mut || ()).unwrap();

        let (run, tree) = world.run("run", &store, "");
        // Only a run's checkout is laid out: never the developer's folder.
        let refused = store.lay_out(&base).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "files are laid out only in a run's own checkout"
        );
        run.lay_out(&base).unwrap();

        let read = |path: &str| std::fs::read(tree.join(path)).unwrap();
        assert_eq!(read("a.txt"), b"one\ntwo\n");
        assert_eq!(read("new.txt"), b"new\n");
        assert_eq!(read("swap/in.txt"), b"inside\n");
        assert_eq!(read("turn"), b"a file now\n");
        assert_eq!(read("kept.log"), b"tracked though ignored\n");
        let runs = tree.join("dir/deep/f.txt").metadata().unwrap();
        assert_eq!(runs.permissions().mode() & 0o111, 0o111);
        assert_eq!(
            std::fs::read_link(tree.join("link")).unwrap(),
            Path::new("a.txt")
        );
        for absent in ["gone.txt", "build.log", ".env"] {
            assert!(!tree.join(absent).exists(), "{absent}");
        }
        // What no snapshot covers stays as the last commit has it.
        assert_eq!(read(".env.example"), b"EXAMPLE=synthetic\n");
        assert_eq!(run.take(&mut || ()).unwrap(), base);
        assert_eq!(store.take(&mut || ()).unwrap(), base);
    }

    /// What a run's agent does in its checkout is the run's snapshot: a file
    /// changed, made or deleted, a link as a link, and nothing that the
    /// ignore rules or a snapshot's own leave out. The developer's folder
    /// and repository, and the chat's own snapshots, are as they were.
    #[test]
    fn what_a_run_changes_in_its_checkout_is_its_snapshot() {
        let world = World::new();
        world.write(".gitignore", b"*.log\n");
        world.write("a.txt", b"one\n");
        world.write("dir/deep/f.txt", b"deep\n");
        world.write("kept.log", b"tracked though ignored\n");
        world.git(&["add", "--force", "."]);
        world.git(&["commit", "--quiet", "-m", "first"]);
        world.write("a.txt", b"one\ntwo\n");
        std::fs::write(world.0.join("home").join("secret"), "private\n").unwrap();
        let store = world.store();
        let base = store.take(&mut || ()).unwrap();
        let (run, tree) = world.run("run", &store, "");
        run.lay_out(&base).unwrap();
        let kept = listing(&world.work());

        let write = |path: &str, held: &str| std::fs::write(tree.join(path), held).unwrap();
        write("a.txt", "one\ntwo\nthree\n");
        write("made.txt", "made\n");
        write("kept.log", "changed though ignored\n");
        write("out.log", "ignored\n");
        write(".env", "KEY=synthetic\n");
        std::fs::remove_file(tree.join("dir/deep/f.txt")).unwrap();
        let secret = world.0.join("home").join("secret");
        symlink(&secret, tree.join("leak")).unwrap();
        std::fs::create_dir(tree.join("nested")).unwrap();
        world.git_in(&tree.join("nested"), &["init", "--quiet"]);
        write("nested/n.txt", "another repository's\n");
        let result = run.take(&mut || ()).unwrap();

        assert_eq!(
            differing(&store, &base, &result),
            [
                "Changed a.txt",
                "Deleted dir/deep/f.txt",
                "Changed kept.log",
                "Added leak",
                "Added made.txt",
            ]
        );
        // A link is held as a link: never what it leads to.
        let leak = store.read(&result, Path::new("leak"), 1024).unwrap();
        assert_eq!(leak.unwrap(), secret.as_os_str().as_encoded_bytes());
        assert_eq!(listing(&world.work()), kept);
        assert_eq!(store.take(&mut || ()).unwrap(), base);
        // A second run's snapshots are its own.
        let (other, _) = world.run("other", &store, "");
        other.lay_out(&base).unwrap();
        assert_eq!(other.take(&mut || ()).unwrap(), base);
        assert_eq!(run.take(&mut || ()).unwrap(), result);
    }

    /// A chat held in a folder of a repository has runs whose checkouts are
    /// of the whole repository, and whose snapshots are of that folder: what
    /// is changed elsewhere in the checkout is no part of one, and a folder
    /// that has become a link, or gone, holds no file.
    #[test]
    fn a_run_of_a_chat_in_a_folder_of_a_repository_covers_that_folder() {
        let world = World::new();
        world.write(".gitignore", b"*.tmp\n");
        world.write("top.txt", b"top\n");
        world.write("sub/a.txt", b"one\n");
        world.write("sub/.envs/kept.txt", b"in a folder so named\n");
        world.git(&["add", "."]);
        world.git(&["commit", "--quiet", "-m", "first"]);
        world.write("top.txt", b"changed outside the folder\n");
        world.write("sub/a.txt", b"one\ntwo\n");
        world.write("sub/new.txt", b"new\n");
        let folder = world.work().join("sub");
        let store = Store::open(&world.0.join("store"), &folder, &world.environment()).unwrap();
        let base = store.take(&mut || ()).unwrap();
        let (top, within) = store.whereabouts().unwrap();
        assert_eq!(top, world.work().canonicalize().unwrap());
        assert_eq!(within, Path::new("sub"));

        let (run, tree) = world.run("run", &store, "sub");
        run.lay_out(&base).unwrap();
        let read = |path: &str| std::fs::read(tree.join(path)).unwrap();
        assert_eq!(read("sub/a.txt"), b"one\ntwo\n");
        assert_eq!(read("sub/new.txt"), b"new\n");
        // Outside the folder, the checkout is as the last commit has it.
        assert_eq!(read("top.txt"), b"top\n");
        assert_eq!(run.take(&mut || ()).unwrap(), base);

        std::fs::write(tree.join("sub/a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(tree.join("sub/made.txt"), "made\n").unwrap();
        std::fs::write(tree.join("sub/out.tmp"), "ignored from the top\n").unwrap();
        std::fs::write(tree.join("top.txt"), "changed by the run\n").unwrap();
        std::fs::write(tree.join("elsewhere.txt"), "made outside\n").unwrap();
        let result = run.take(&mut || ()).unwrap();
        assert_eq!(
            differing(&store, &base, &result),
            ["Changed a.txt", "Added made.txt"]
        );

        // The folder as a link to another: nothing is read through it.
        std::fs::remove_dir_all(tree.join("sub")).unwrap();
        std::fs::create_dir(world.0.join("other")).unwrap();
        std::fs::write(world.0.join("other").join("a.txt"), "another folder's\n").unwrap();
        symlink(world.0.join("other"), tree.join("sub")).unwrap();
        let linked = run.take(&mut || ()).unwrap();
        assert!(held(&store, &linked).is_empty(), "{linked}");
        std::fs::remove_file(tree.join("sub")).unwrap();
        assert_eq!(run.take(&mut || ()).unwrap(), linked);
        // And a file where the last commit has the folder gives way to it.
        let (again, tree) = world.run("again", &store, "sub");
        std::fs::remove_dir_all(tree.join("sub")).unwrap();
        std::fs::write(tree.join("sub"), "a file here\n").unwrap();
        again.lay_out(&base).unwrap();
        assert_eq!(again.take(&mut || ()).unwrap(), base);
    }

    /// Nothing the settings of a run's own repository name is started when
    /// its files are recorded: its agent can write them.
    #[test]
    fn nothing_a_runs_own_repository_names_is_started() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        world.git(&["add", "."]);
        world.git(&["commit", "--quiet", "-m", "first"]);
        let store = world.store();
        let base = store.take(&mut || ()).unwrap();
        let (run, tree) = world.run("run", &store, "");
        run.lay_out(&base).unwrap();
        let marker = world.0.join("started");
        let hook = world.0.join("hook");
        std::fs::write(
            &hook,
            format!("#!/bin/sh\necho started >>{}\n", marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        world.git_in(
            &tree,
            &["config", "core.fsmonitor", &hook.to_string_lossy()],
        );
        std::fs::write(tree.join("a.txt"), "one\ntwo\n").unwrap();
        let result = run.take(&mut || ()).unwrap();
        assert_eq!(differing(&store, &base, &result), ["Changed a.txt"]);
        assert!(!marker.exists());
        // A Git that opens that repository does start it: the setting is
        // one that takes effect.
        world.git_in(&tree, &["status"]);
        assert!(marker.exists());
    }

    /// A run's checkout is listed by the person's own ignore rules and the
    /// repository's, as the developer's folder is: where the person names
    /// no file of theirs, the one Git reads then.
    #[test]
    fn a_runs_checkout_is_listed_by_the_ignore_rules_the_developers_folder_is() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        world.git(&["add", "."]);
        world.git(&["commit", "--quiet", "-m", "first"]);
        let home = world.0.join("home");
        std::fs::create_dir_all(home.join(".config/git")).unwrap();
        std::fs::write(home.join(".config/git/ignore"), "*.unnamed\n").unwrap();
        std::fs::write(world.work().join(".git/info/exclude"), "*.local\n").unwrap();
        let store = world.store();
        let base = store.take(&mut || ()).unwrap();
        assert_eq!(store.rules().unwrap(), b"*.unnamed\n\n*.local\n\n");
        // A file the person names is read in place of that one, as Git does.
        std::fs::write(home.join(".gitconfig"), "[core]\n\texcludesFile = ~/mine\n").unwrap();
        std::fs::write(home.join("mine"), "*.mine\n").unwrap();
        assert_eq!(store.rules().unwrap(), b"*.mine\n\n*.local\n\n");

        let (run, tree) = world.run("run", &store, "");
        run.lay_out(&base).unwrap();
        for made in ["a.mine", "b.local", "c.unnamed", "d.txt"] {
            std::fs::write(tree.join(made), "made\n").unwrap();
            world.write(made, b"made\n");
        }
        let result = run.take(&mut || ()).unwrap();
        assert_eq!(
            differing(&store, &base, &result),
            ["Added c.unnamed", "Added d.txt"]
        );
        // As the developer's own folder is snapshotted with the same files.
        assert_eq!(store.take(&mut || ()).unwrap(), result);
    }

    /// Two snapshots that came of one are merged in the store alone: what
    /// each changed is in the one that results, and a file both changed in
    /// the same place is named, with both sides marked in it.
    #[test]
    fn two_snapshots_that_came_of_one_are_merged_or_their_conflicts_named() {
        let world = World::new();
        let numbered = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n7\n8\n{last}\n");
        let store = world.store();
        // The files as `a.txt` and `b.txt` say, with or without `extra`.
        let state = |a: &str, b: Option<&str>, extra: Option<&str>| {
            world.write("a.txt", a.as_bytes());
            for (name, held) in [("b.txt", b), ("mine.txt", None), ("theirs.txt", None)] {
                let _ = std::fs::remove_file(world.work().join(name));
                if let Some(held) = held {
                    world.write(name, held.as_bytes());
                }
            }
            if let Some(extra) = extra {
                world.write(extra, b"made\n");
            }
            store.take(&mut || ()).unwrap()
        };
        let base = state(&numbered("1", "9"), Some("b\n"), None);
        let ours = state(&numbered("one", "9"), Some("b\n"), Some("mine.txt"));
        let theirs = state(&numbered("1", "nine"), None, Some("theirs.txt"));
        let kept = listing(&world.work());

        let Merged::Clean(both) = store.merged(&base, &ours, &theirs, "run-1").unwrap() else {
            panic!("the two change different lines and different files");
        };
        let read = |tree: &str, path: &str| {
            let held = store.read(tree, Path::new(path), 4096).unwrap();
            held.map(|held| String::from_utf8(held).unwrap())
        };
        assert_eq!(read(&both, "a.txt").unwrap(), numbered("one", "nine"));
        assert_eq!(held(&store, &both), ["a.txt", "mine.txt", "theirs.txt"]);
        // The same again is the same snapshot; and one side unchanged
        // leaves the other.
        let again = store.merged(&base, &ours, &theirs, "run-1").unwrap();
        assert_eq!(again, Merged::Clean(both));
        let same = |tree: &str| Merged::Clean(tree.to_owned());
        assert_eq!(
            store.merged(&base, &ours, &base, "run-1").unwrap(),
            same(&ours)
        );
        assert_eq!(
            store.merged(&base, &base, &theirs, "run-1").unwrap(),
            same(&theirs)
        );
        assert_eq!(
            store.merged(&base, &ours, &ours, "run-1").unwrap(),
            same(&ours)
        );

        // The same line changed two ways, and a file one deleted that the
        // other changed.
        let clash = state(&numbered("uno", "9"), Some("b\nchanged\n"), None);
        let gone = state(&numbered("one", "9"), None, None);
        let Merged::Conflicts(marked, files) = store.merged(&base, &gone, &clash, "run-2").unwrap()
        else {
            panic!("both changed the first line, and one deleted what the other changed");
        };
        assert_eq!(files, paths(&["a.txt", "b.txt"]));
        let a = read(&marked, "a.txt").unwrap();
        let sides = "<<<<<<< yours\none\n=======\nuno\n>>>>>>> run-2\n2\n";
        assert!(a.starts_with(sides), "{a}");
        assert_eq!(read(&marked, "b.txt").unwrap(), "b\nchanged\n");
        // Nothing but the store was written.
        std::fs::remove_file(world.work().join("b.txt")).ok();
        world.write("a.txt", numbered("1", "nine").as_bytes());
        world.write("theirs.txt", b"made\n");
        assert_eq!(listing(&world.work()).len(), kept.len());

        for label in ["", "yours", "Run 1", "run/1", "-", "run-1"] {
            let named = store.merged(&base, &ours, &theirs, label);
            assert_eq!(named.is_ok(), matches!(label, "-" | "run-1"), "{label}");
        }
        let unnamed = store
            .merged(&base, "no snapshot", &theirs, "run-1")
            .unwrap_err();
        assert_eq!(unnamed.to_string(), "`no snapshot` names no snapshot");
    }

    /// Read as the chat starts Git on a run's checkout, the checkout gives
    /// the snapshots it gives read by Git plainly.
    #[test]
    fn a_runs_checkout_read_as_the_chat_reads_it_gives_the_same_snapshots() {
        let world = World::new();
        world.write(".gitignore", b"*.log\n");
        world.write("top.txt", b"top\n");
        world.write("sub/a.txt", b"one\n");
        world.write("sub/dir/f.txt", b"deep\n");
        world.git(&["add", "."]);
        world.git(&["commit", "--quiet", "-m", "first"]);
        world.write("sub/a.txt", b"one\ntwo\n");
        let folder = world.work().join("sub");
        let store = Store::open(&world.0.join("store"), &folder, &world.environment()).unwrap();
        let base = store.take(&mut || ()).unwrap();
        let (plain, tree) = world.run("run", &store, "sub");
        let own = world.0.join("run").join("own");
        let view = crate::acp::checkout_view(&tree, &store.dir, &own).unwrap();
        let closed = Store::apart(&store.dir, &tree, Path::new("sub"), &own, view).unwrap();
        closed.lay_out(&base).unwrap();
        assert_eq!(
            std::fs::read(tree.join("sub/a.txt")).unwrap(),
            b"one\ntwo\n"
        );
        assert_eq!(closed.take(&mut || ()).unwrap(), base);

        std::fs::write(tree.join("sub/a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(tree.join("sub/made.txt"), "made\n").unwrap();
        std::fs::write(tree.join("sub/out.log"), "ignored\n").unwrap();
        std::fs::write(tree.join("top.txt"), "outside the folder\n").unwrap();
        std::fs::remove_file(tree.join("sub/dir/f.txt")).unwrap();
        std::fs::write(world.0.join("home").join("secret"), "private\n").unwrap();
        symlink(world.0.join("home").join("secret"), tree.join("sub/leak")).unwrap();
        let result = closed.take(&mut || ()).unwrap();
        assert_eq!(
            differing(&store, &base, &result),
            [
                "Changed a.txt",
                "Deleted dir/f.txt",
                "Added leak",
                "Added made.txt",
            ]
        );
        assert_eq!(plain.take(&mut || ()).unwrap(), result);
        // The folder gone, it is a snapshot of no file either way.
        std::fs::remove_dir_all(tree.join("sub")).unwrap();
        let none = closed.take(&mut || ()).unwrap();
        assert!(held(&store, &none).is_empty());
        assert_eq!(plain.take(&mut || ()).unwrap(), none);
    }

    /// A store for a run's checkout is one a chat has made, for a folder
    /// inside that checkout.
    #[test]
    fn a_runs_checkout_is_read_by_a_store_the_chat_made_and_from_inside_it() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        let store = world.store();
        store.take(&mut || ()).unwrap();
        let view = || View {
            start: vec![GIT.into()],
            store: store.dir.clone(),
            work: world.work(),
            own: world.0.join("own"),
        };
        let apart = |dir: &Path, within: &str| {
            Store::apart(
                dir,
                &world.work(),
                Path::new(within),
                &world.0.join("own"),
                view(),
            )
        };
        assert!(apart(&store.dir, "").is_ok());
        assert!(apart(&store.dir, "sub/deeper").is_ok());
        for outside in ["..", "sub/../..", "/tmp"] {
            let why = apart(&store.dir, outside).unwrap_err();
            assert_eq!(why.to_string(), "the folder is outside its checkout");
        }
        let why = apart(&world.0.join("no-store"), "").unwrap_err();
        assert_eq!(why.to_string(), "this chat has no snapshot of the files");
    }
}
