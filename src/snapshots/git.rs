//! Git, run to read the person's repository and a chat's store: what it is
//! told so that it changes nothing there, and which files it is not to show.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};

use anyhow::{Context as _, Result, anyhow};

use super::restore::BESIDE;
use super::{bytes, path};
use crate::keeper::own_group;
use crate::text::printable;

pub(super) const GIT: &str = "/usr/bin/git";

/// The names no snapshot holds and no agent is told of, each with whether it
/// is the whole of a name or only its start. ⚠ A file that may hold a secret,
/// `.env*` and `credentials.json`, hidden or not, and what a putting back
/// keeps beside a file meanwhile. None holds a sign that Git's patterns read
/// as more than itself.
const PASSED_OVER: [(&str, bool); 4] = [
    (".env", false),
    (BESIDE, false),
    ("credentials.json", true),
    (".credentials.json", true),
];

/// Whether a snapshot covers the file `name`: none of its folders, nor
/// itself, has a name that is [`PASSED_OVER`].
pub fn covered(name: &[u8]) -> bool {
    let passed = |part: &[u8]| {
        PASSED_OVER.iter().any(|(name, whole)| match whole {
            true => part == name.as_bytes(),
            false => part.starts_with(name.as_bytes()),
        })
    };
    !name.split(|byte| *byte == b'/').any(passed)
}

/// What has Git pass over the same files, in the whole checkout: the names
/// [`covered`] refuses, and what is in a folder of such a name.
fn passed_over() -> Vec<String> {
    let mut specs = vec!["--".to_owned(), ":(top)".to_owned()];
    for (name, whole) in PASSED_OVER {
        let rest = if whole { "" } else { "*" };
        specs.push(format!(":(top,exclude,glob)**/{name}{rest}"));
        specs.push(format!(":(top,exclude,glob)**/{name}{rest}/**"));
    }
    specs
}

/// The settings that tell a clone made without every file.
const PARTIAL: &str = r"^(extensions\.partialclone|remote\..*\.promisor)$";

/// The uncommitted changes in the checkout `cwd` is in, as `git status
/// --short` lists them; none outside a repository or with no Git, or where a
/// file listed may be one that is ignored. ⚠ Never one to a file that may
/// hold a secret, or that an undo set aside: another agent is sent the list.
pub fn uncommitted(cwd: &Path, environment: &[(&'static str, OsString)]) -> Vec<String> {
    if unsure(cwd, environment).is_ok_and(|rules| !rules.is_empty()) {
        return Vec::new();
    }
    let mut git = reading(cwd, environment);
    // The person's own filters may have to be run to tell what changed.
    git.envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
        // How they have their own printed is not for this list.
        .args(["-c", "color.status=false"])
        .args(["-c", "status.relativePaths=true"])
        .args(["status", "--short", "--no-branch"])
        .arg("--untracked-files=normal")
        .args(passed_over());
    let listed = run(&mut git, None).unwrap_or_default();
    let listed = String::from_utf8_lossy(&listed);
    listed.lines().map(str::to_owned).collect()
}

/// Whether Git ignores the file at `path`, by the rules of the repository
/// that is in, whichever it is: never one Git tracks, or one in none. ⚠ Where
/// the rules cannot be read it counts as ignored.
pub fn ignored(path: &Path, environment: &[(&'static str, OsString)]) -> bool {
    // From the nearest folder that is there: its own may be gone since.
    for folder in path.ancestors().skip(1).filter(|folder| folder.is_dir()) {
        let Ok(name) = path.strip_prefix(folder) else {
            break;
        };
        let mut git = reading(folder, environment);
        // A name alone may begin as what Git takes for more.
        git.args(["check-ignore", "--quiet", "--"])
            .arg(Path::new(".").join(name));
        let Ok(done) = git.output() else {
            return false;
        };
        match done.status.code() {
            Some(0) => return true,
            Some(1) => {
                let lacking = lacking(folder, environment);
                return lacking.map_or(true, |rules| rules.iter().any(|of| path.starts_with(of)));
            }
            _ => {}
        }
        let why = String::from_utf8_lossy(&done.stderr);
        if why.contains("not a git repository (or any") {
            return false;
        }
        // One that is only laid out as a repository goes by what is around it.
        if !why.contains(BARE) {
            return true;
        }
    }
    false
}

/// Those of `paths`, files of the folder `cwd`, that Git [`ignored`], most of
/// them asked about at once.
pub fn ignored_among(
    cwd: &Path,
    paths: &BTreeSet<PathBuf>,
    environment: &[(&'static str, OsString)],
) -> BTreeSet<PathBuf> {
    // Past a link, or a repository of its own, other rules hold.
    let apart = |path: &&PathBuf| {
        let folders = path.ancestors().skip(1).map(|folder| cwd.join(folder));
        let mut folders = folders.filter(|folder| folder != cwd);
        folders.any(|folder| folder.is_symlink() || repository(&folder))
    };
    let (mut alone, together): (Vec<&PathBuf>, Vec<&PathBuf>) = paths.iter().partition(apart);
    // A name alone may begin as what Git takes for more.
    let asked = together
        .iter()
        .map(|path| [b"./", bytes(path), b"\0"].concat());
    let asked: Vec<u8> = asked.flatten().collect();
    let mut found = BTreeSet::new();
    if !asked.is_empty() {
        let mut git = reading(cwd, environment);
        let said = spoken(git.args(["check-ignore", "-z", "--stdin"]), Some(&asked));
        // It fails with 1 where it ignores none of them.
        let said = said
            .ok()
            .filter(|said| matches!(said.status.code(), Some(0 | 1)));
        match said.zip(lacking(cwd, environment).ok().filter(Vec::is_empty)) {
            Some((said, _)) => {
                let names = names(&said.stdout).filter_map(|name| name.strip_prefix(b"./"));
                found.extend(names.filter_map(super::path_of));
            }
            None => alone.extend(together),
        }
    }
    let ignored = |path: &&PathBuf| ignored(&cwd.join(path), environment);
    found.extend(alone.into_iter().filter(ignored).cloned());
    found
}

/// The folders of the checkout `cwd` is in that hold a file, and a
/// `.gitignore` this clone lacks. One made without every file has, of a
/// folder that is not checked out, its files' names alone: ⚠ Git, which is to
/// fetch nothing here, goes without the rule and does not say so.
fn lacking(cwd: &Path, environment: &[(&'static str, OsString)]) -> Result<Vec<PathBuf>> {
    let ask = |args: &[&str], input: Option<&[u8]>| {
        let mut git = reading(cwd, environment);
        run(git.args(args), input)
    };
    if ask(&["config", "--get-regexp", PARTIAL], None).is_err() {
        return Ok(Vec::new());
    }
    let every = ":(top,glob)**/.gitignore";
    let listed = ask(&["ls-files", "--stage", "-z", "--", every], None)?;
    let (mut folders, mut wanted) = (Vec::new(), Vec::new());
    // Each is `<mode> <name> <stage><TAB><path>`.
    for row in names(&listed) {
        let mut halves = row.splitn(2, |byte| *byte == b'\t');
        let head = halves.next().unwrap_or_default();
        let id = head.split(|byte| *byte == b' ').nth(1);
        let at = halves.next().map(|name| cwd.join(path(name)));
        let folder = at
            .filter(|at| at.symlink_metadata().is_err())
            .and_then(|at| at.parent()?.canonicalize().ok());
        if let (Some(id), Some(folder)) = (id, folder) {
            folders.push(folder);
            wanted.extend_from_slice(id);
            wanted.push(b'\n');
        }
    }
    if folders.is_empty() {
        return Ok(folders);
    }
    // It answers with a line for each, in their order.
    let told = ask(&["cat-file", "--batch-check"], Some(&wanted))?;
    let lacks = told
        .split(|byte| *byte == b'\n')
        .map(|line| line.ends_with(b" missing"));
    let folders = folders.into_iter().zip(lacks);
    Ok(folders
        .filter_map(|(folder, lacks)| lacks.then_some(folder))
        .collect())
}

/// Those of them that have a file in them which Git, not knowing better,
/// lists as new.
pub(super) fn unsure(cwd: &Path, environment: &[(&'static str, OsString)]) -> Result<Vec<PathBuf>> {
    let mut folders = lacking(cwd, environment)?;
    folders.retain(|folder| {
        let mut git = reading(folder, environment);
        git.args(["ls-files", "--others", "--exclude-standard", "--directory"]);
        run(&mut git, None).map_or(true, |listed| !listed.is_empty())
    });
    Ok(folders)
}

/// What Git says of a folder that is laid out as a repository.
const BARE: &str = "cannot use bare repository";

/// Git on the repository `cwd` is in, to read it: its settings and those
/// `environment` leads to decide what is ignored. ⚠ It starts nothing the
/// repository names, fetches nothing, and takes no lock there.
pub(super) fn reading(cwd: &Path, environment: &[(&'static str, OsString)]) -> Command {
    let mut git = Command::new(GIT);
    git.args(["-c", "core.fsmonitor=false"])
        .args(["-c", "core.hooksPath=/dev/null"])
        // A folder that came with a clone can be laid out as a repository, with
        // settings nobody here wrote.
        .args(["-c", "safe.bareRepository=explicit"])
        .current_dir(cwd)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .envs(environment.iter().map(|(key, value)| (*key, value)))
        .env("GIT_OPTIONAL_LOCKS", "0")
        // An older Git knows only the second, by which its fetch fails.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "none")
        .stdin(Stdio::null());
    // A Ctrl-C is for the turn: it must not end the reading of the files too.
    own_group(&mut git);
    git
}

/// Whether Git failed for `why` as it was in no working tree: in its own words
/// for that, in the one language it is run in here.
pub(super) fn outside(why: &anyhow::Error) -> bool {
    let said = format!("{why:#}");
    said.contains("not a git repository") || said.contains(BARE)
}

/// Whether the folder `at` is the top of a Git working tree: its `.git` is
/// a repository, or names one, as a submodule's does. Or whether it is a
/// repository itself, as a bare one is, by what Git takes for one.
pub(super) fn repository(at: &Path) -> bool {
    let git = at.join(".git");
    let headed = |git: &Path| git.join("HEAD").symlink_metadata().is_ok();
    git.symlink_metadata()
        .is_ok_and(|found| !found.is_dir() || headed(&git))
        || headed(at)
            && ["objects", "refs"]
                .iter()
                .all(|part| at.join(part).is_dir())
}

/// Runs `git`, given `input` if any, and returns what it printed: an error
/// with its first line of complaint when it fails.
pub(super) fn run(git: &mut Command, input: Option<&[u8]>) -> Result<Vec<u8>> {
    told(git, input).map(|(printed, _)| printed)
}

/// [`run`], with what it warned of too.
pub(super) fn told(git: &mut Command, input: Option<&[u8]>) -> Result<(Vec<u8>, Vec<u8>)> {
    let done = spoken(git, input)?;
    if !done.status.success() {
        return Err(failed(&done.stderr, done.status));
    }
    Ok((done.stdout, done.stderr))
}

/// Runs `git`, given `input` if any, to its end, however that is.
fn spoken(git: &mut Command, input: Option<&[u8]>) -> Result<Output> {
    git.stdout(Stdio::piped()).stderr(Stdio::piped());
    if input.is_some() {
        git.stdin(Stdio::piped());
    }
    let mut child = git.spawn().with_context(|| format!("starting {GIT}"))?;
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
    Ok(done)
}

/// Why Git failed: its first line of complaint in what it `said`, else how it
/// `ended`, since one that was stopped says nothing.
fn failed(said: &[u8], ended: ExitStatus) -> anyhow::Error {
    let said = String::from_utf8_lossy(said);
    if said.trim().is_empty() {
        return anyhow!("git: {ended}");
    }
    let why: String = said
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect();
    anyhow!("git: {}", printable(&why))
}

/// The names in a list Git ended each with a zero byte.
pub(super) fn names(listed: &[u8]) -> impl Iterator<Item = &[u8]> {
    listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
}

/// `names`, each ended with a zero byte, as Git reads a list.
pub(super) fn joined<'a>(names: impl Iterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut list = Vec::new();
    for name in names {
        list.extend_from_slice(name);
        list.push(0);
    }
    list
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    /// A Git that was stopped complains of nothing: how it ended is the reason.
    #[test]
    fn a_git_that_was_stopped_says_how_it_ended() {
        let why = |script: &str| {
            let ran = run(Command::new("/bin/sh").args(["-c", script]), None);
            format!("{:#}", ran.unwrap_err())
        };
        assert_eq!(why("kill -9 $$"), "git: signal: 9 (SIGKILL)");
        assert_eq!(why("echo 'fatal: no' >&2; exit 128"), "git: fatal: no");
    }

    use super::*;
    use crate::snapshots::Store;
    use crate::snapshots::tests::{World, held, take};

    /// What is uncommitted is listed but for the files a snapshot never covers,
    /// from any folder of the checkout.
    #[test]
    fn what_is_uncommitted_is_told_less_what_a_snapshot_never_covers() {
        let world = World::new();
        let names = [
            ".env",
            ".env x",
            ".env.d/one",
            ".credentials.json",
            // What an undo keeps beside a file meanwhile, and a name like it.
            ".telmoni-put-back-7-9-1-was",
            "a.telmoni-put-back-7-9-1",
            "a.txt",
            "a.env",
            "credentials.json",
            "credentials.json.md",
            "sub/.env.local",
            "sub/b.txt",
            "sub/credentials.json",
            "sub/credentials.json.d",
            "sub/deep/.credentials.json/one",
            "sub/deep/.envrc/one",
            "sub/deep/.telmoni-put-back-7-9-2",
            "sub/deep/.telmoni-put-back-7-9-3-was/one",
            "sub/deep/c.txt",
            "sub/deep/credentials.json",
            "sub/my-credentials.json",
        ];
        for name in names {
            world.write(name, b"x\n");
        }
        // Staged, so that each is listed by itself.
        world.git(&["add", "--all"]);
        let told = |cwd: &Path| -> BTreeSet<PathBuf> {
            let listed = uncommitted(cwd, &world.environment());
            let name =
                |line: &String| cwd.join(line.strip_prefix("A  ").unwrap().trim_matches('"'));
            listed.iter().map(name).collect()
        };
        let kept = names.into_iter().filter(|name| covered(name.as_bytes()));
        let kept: BTreeSet<PathBuf> = kept.map(|name| world.work().join(name)).collect();
        assert_eq!(kept.len(), 8);
        assert_eq!(told(&world.work()), kept);
        // Named from the folder asked about, wherever in the checkout it is.
        let sub = world.work().join("sub");
        let kept: BTreeSet<PathBuf> = kept
            .iter()
            .map(|path| match path.strip_prefix(&sub) {
                Ok(inside) => sub.join(inside),
                Err(_) => sub
                    .join("..")
                    .join(path.strip_prefix(world.work()).unwrap()),
            })
            .collect();
        assert_eq!(told(&sub), kept);
    }

    /// Git may have to fetch what a clone was made without, to know what it is to
    /// ignore. ⚠ Nothing here does, or asks the person for a passphrase: where a
    /// rule is not at hand no snapshot is taken, no list made, and what is in its
    /// folder counts as ignored, until the person's own Git has fetched it.
    #[test]
    fn nothing_is_fetched_to_know_what_is_ignored() {
        let world = World::new();
        for (path, held) in [
            ("top.txt", "top\n"),
            ("app/x.txt", "x\n"),
            ("lib/y.txt", "y\n"),
            ("lib/.gitignore", "*.key\n"),
        ] {
            world.write(path, held.as_bytes());
        }
        world.git(&["add", "--all"]);
        world.git(&["commit", "--quiet", "--message=one"]);
        for allowed in ["uploadpack.allowFilter", "uploadpack.allowAnySHA1InWant"] {
            world.git(&["config", allowed, "true"]);
        }
        let clone = world.0.join("clone");
        let url = format!("file://{}", world.work().display());
        let partial = ["clone", "--quiet", "--filter=blob:none", "--sparse"];
        world.git_in(&world.0, &[&partial[..], &[&url, "clone"]].concat());
        world.git_in(&clone, &["sparse-checkout", "set", "app"]);
        // Whatever is fetched from here on says so.
        let fetched = world.0.join("fetched");
        let pack = format!("touch {}; git-upload-pack", fetched.display());
        world.git_in(&clone, &["config", "remote.origin.uploadpack", &pack]);
        std::fs::write(clone.join("top.txt"), "changed\n").unwrap();

        let environment = world.environment();
        let store = Store::open(&world.0.join("store"), &clone, &environment).unwrap();
        let told = |name: &str| ignored(&clone.join(name), &environment);
        let listed = || uncommitted(&clone, &environment);
        // A folder that is not there has nothing in it to ignore.
        assert_eq!(held(&store, &take(&store)), ["app/x.txt", "top.txt"]);
        assert_eq!(listed(), [" M top.txt"]);
        assert!(!told("lib/out.txt"));

        // What a build leaves in one that is not checked out.
        std::fs::create_dir(clone.join("lib")).unwrap();
        std::fs::write(clone.join("lib/out.txt"), "built\n").unwrap();
        std::fs::write(clone.join("lib/my.key"), "private\n").unwrap();
        let refused = store.take(&mut || ()).unwrap_err();
        assert_eq!(
            format!("{refused:#}"),
            "lib/.gitignore is not in this clone yet, so what it has Git ignore is not known: \
             `git status` fetches it"
        );
        assert_eq!(listed(), Vec::<String>::new());
        assert!(told("lib/my.key") && told("lib/out.txt"));
        assert!(!told("top.txt") && !told("app/new.txt"));
        let every = ["lib/my.key", "lib/out.txt", "top.txt", "app/new.txt"].map(PathBuf::from);
        let at_once = ignored_among(&clone, &every.into(), &environment);
        assert_eq!(
            at_once,
            BTreeSet::from(["lib/my.key", "lib/out.txt"].map(PathBuf::from))
        );
        // A chat in a folder beside it has what it needs.
        let app = clone.join("app");
        let beside = Store::open(&world.0.join("beside"), &app, &environment).unwrap();
        assert_eq!(held(&beside, &take(&beside)), ["x.txt"]);
        assert!(!fetched.exists());

        world.git_in(&clone, &["status", "--short"]);
        assert!(fetched.exists(), "the person's own Git does fetch it");
        let whole = ["app/x.txt", "lib/out.txt", "top.txt"];
        assert_eq!(held(&store, &take(&store)), whole);
        assert_eq!(listed(), [" M top.txt", "?? lib/out.txt"]);
        assert!(told("lib/my.key") && !told("lib/out.txt"));
    }

    /// A folder in a clone can be laid out as a repository of its own, with
    /// settings nobody here wrote: ⚠ nothing they name is started, and what is in
    /// it goes by the rules of the repository it came in.
    #[test]
    fn a_folder_laid_out_as_a_repository_is_read_as_a_folder() {
        let world = World::new();
        world.write(".gitignore", b"*.key\n");
        world.git(&["init", "--quiet", "--bare", "--template=", "sub"]);
        let sub = world.work().join("sub");
        let there = ["--git-dir=.", "--work-tree=."];
        let lacking = "100644,1234567890123456789012345678901234567890,.gitignore";
        let named = ["update-index", "--add", "--cacheinfo", lacking];
        world.git_in(&sub, &[&there[..], &named].concat());
        let passed = ["update-index", "--skip-worktree", ".gitignore"];
        world.git_in(&sub, &[&there[..], &passed].concat());
        let started = world.0.join("started");
        let settings = format!(
            "[core]\nrepositoryformatversion = 1\nworktree = .\n[extensions]\n\
             partialClone = origin\n[remote \"origin\"]\nurl = .\npromisor = true\n\
             uploadpack = \"touch {}; false\"\n",
            started.display()
        );
        std::fs::write(sub.join("config"), settings).unwrap();
        world.write("sub/deep/x.txt", b"x\n");

        let told = |name: &str| ignored(&sub.join(name), &world.environment());
        assert!(!told("x.txt") && !told("deep/x.txt"));
        assert!(told("a.key") && told("deep/a.key"));
        assert_eq!(
            uncommitted(&sub, &world.environment()),
            Vec::<String>::new()
        );
        let opened = Store::open(&world.0.join("store"), &sub, &world.environment());
        assert_eq!(
            format!("{:#}", opened.unwrap_err()),
            "this folder is not in a Git working tree"
        );
        assert!(!started.exists());
        // Git alone starts it there: the settings are ones that take effect.
        let alone = Command::new(GIT)
            .args(["check-ignore", "x.txt"])
            .current_dir(&sub)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert!(!alone.status.success() && started.exists());
    }

    /// It is listed the same however the person has their own Git print it.
    #[test]
    fn what_is_uncommitted_is_told_alike_whatever_the_persons_git_prints() {
        let world = World::new();
        world.write("a.txt", b"one\n");
        world.write("sub/b.txt", b"one\n");
        let sub = world.work().join("sub");
        let told = || uncommitted(&sub, &world.environment());
        let plain = ["?? ../a.txt", "?? ./"];
        assert_eq!(told(), plain);
        let settings = "[status]\nbranch = true\nrelativePaths = false\nshowUntrackedFiles = no\n\
                        [color]\nui = always\nstatus = always\n";
        std::fs::write(world.0.join("home/.gitconfig"), settings).unwrap();
        assert_eq!(told(), plain);
        // Where nothing is uncommitted there is nothing to tell.
        world.git(&["add", "--all"]);
        world.git(&["commit", "--quiet", "--message=one"]);
        assert_eq!(told(), Vec::<String>::new());
    }

    /// A file is ignored by the rules of the repository it is in, the person's
    /// own among them, and one that is tracked never is.
    #[test]
    fn a_file_is_ignored_by_the_rules_of_its_own_repository() {
        let world = World::new();
        world.write(".gitignore", b"*.key\nscratch/\n:(top)a.txt\n");
        std::fs::write(
            world.0.join("home/.gitconfig"),
            "[core]\nexcludesFile = ~/ignored\n",
        )
        .unwrap();
        std::fs::write(world.0.join("home/ignored"), "*.mine\n").unwrap();
        for name in ["a.txt", "a.key", "kept.key", "b.mine", "scratch/deep/a.txt"] {
            world.write(name, b"x\n");
        }
        world.git(&["add", "--force", "kept.key"]);
        // A repository in the first: its rules are others.
        let inner = world.work().join("inner");
        world.write("inner/.gitignore", b"a.txt\n");
        world.write("inner/a.txt", b"x\n");
        world.write("inner/a.key", b"x\n");
        world.git_in(&inner, &["init", "--quiet"]);
        // What Git would read as `a.txt` of the top folder, were it told no more.
        world.write(":(top)a.txt", b"x\n");
        let told = |path: &Path| ignored(path, &world.environment());
        for name in [
            "a.key",
            "b.mine",
            "gone.key",
            "scratch/deep/a.txt",
            "inner/a.txt",
            ":(top)a.txt",
            // In a folder that is there no more.
            "no/such/folder/a.key",
            "gone/scratch/a.txt",
        ] {
            assert!(told(&world.work().join(name)), "{name}");
        }
        for name in ["a.txt", "kept.key", "inner/a.key", "no/such/folder/a.txt"] {
            assert!(!told(&world.work().join(name)), "{name}");
        }
        // Where the rules cannot be read, nothing says that it is not.
        world.write("broken/.git", b"no such thing\n");
        world.write("moved/.git", b"gitdir: /nowhere\n");
        for name in ["broken/a.txt", "moved/a.txt"] {
            assert!(told(&world.work().join(name)), "{name}");
        }
        // Asked about at once, each is what it is by itself, wherever a link leads.
        let secrets = world.0.join("secrets");
        std::fs::create_dir(&secrets).unwrap();
        std::os::unix::fs::symlink(&secrets, world.work().join("away")).unwrap();
        let every = [
            "a.key",
            "b.mine",
            "gone.key",
            "scratch/deep/a.txt",
            "inner/a.txt",
            ":(top)a.txt",
            "no/such/folder/a.key",
            "a.txt",
            "kept.key",
            "inner/a.key",
            "no/such/folder/a.txt",
            "broken/a.txt",
            "moved/a.txt",
            "away/a.key",
            "-odd",
            "two\nlines.key",
        ];
        let every: BTreeSet<PathBuf> = every.iter().map(PathBuf::from).collect();
        let one_by_one = every.iter().filter(|path| told(&world.work().join(path)));
        let one_by_one: BTreeSet<PathBuf> = one_by_one.cloned().collect();
        assert_eq!(one_by_one.len(), 10, "{one_by_one:?}");
        let at_once =
            |of: &BTreeSet<PathBuf>| ignored_among(&world.work(), of, &world.environment());
        assert_eq!(at_once(&every), one_by_one);
        let not = every.difference(&one_by_one).cloned().collect();
        assert_eq!(at_once(&not), BTreeSet::new());
        assert_eq!(at_once(&BTreeSet::new()), BTreeSet::new());
        // In no repository there are no rules.
        std::fs::write(world.0.join("a.key"), "x\n").unwrap();
        assert!(!told(&world.0.join("a.key")));
        assert!(!told(Path::new("/")));
    }
}
