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
mod tests;
