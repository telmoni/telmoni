//! Shared Git and path rules keep reviews, runs and snapshots on the same working files.

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Result, bail};

pub(crate) const GIT: &str = "/usr/bin/git";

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

/// The names in a list Git ended each with a zero byte.
pub(crate) fn names(listed: &[u8]) -> impl Iterator<Item = &[u8]> {
    listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
}

/// Whether a file named `name` may hold a secret, which no snapshot or
/// review copy takes: `.env*` and `credentials.json`.
pub(crate) fn secret(name: &[u8]) -> bool {
    name.starts_with(b".env") || name == b"credentials.json"
}

/// Whether `path` only goes down: no root, `.` or `..` in it.
pub(crate) fn downward(path: &Path) -> bool {
    path.components()
        .all(|part| matches!(part, Component::Normal(_)))
}

/// The folder `within` of the checkout `tree`, where a run's agent and a
/// project's tests are started.
pub(crate) fn folder(tree: &Path, within: &Path) -> Result<PathBuf> {
    if !downward(within) {
        bail!("a run's folder must be inside its checkout");
    }
    Ok(tree.canonicalize()?.join(within))
}
