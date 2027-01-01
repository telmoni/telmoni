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

    use super::*;
    use crate::snapshots::Store;
    use crate::snapshots::tests::{World, held, take};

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
}
