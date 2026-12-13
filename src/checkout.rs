//! Shared Git and path rules keep reviews, runs and snapshots on the same working files.

use std::ffi::{OsStr, OsString};
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use anyhow::{Context, Result, bail};

use crate::output::printable;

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

/// Why `git` could not be started, naming what was.
pub(crate) fn starting(git: &Command) -> String {
    format!("starting {}", Path::new(git.get_program()).display())
}

/// Runs `git`, given `input` if any, and returns what it printed: an error
/// with its first line of complaint when it fails.
pub(crate) fn run(git: &mut Command, input: Option<&[u8]>) -> Result<Vec<u8>> {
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
        return Err(failed(done.status, &done.stderr));
    }
    Ok(done.stdout)
}

/// The status of a command that `timeout` stopped.
const TOOK_TOO_LONG: i32 = 124;

/// Why Git failed, from what it `said`: its first line of complaint, or how
/// it ended where it said nothing, as a Git killed does.
pub(crate) fn failed(status: ExitStatus, said: &[u8]) -> anyhow::Error {
    let said = String::from_utf8_lossy(said);
    let why: String = said
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect();
    if why.trim().is_empty() {
        return anyhow::anyhow!("git: it ended with {status}");
    }
    anyhow::anyhow!("git: {}", printable(&why))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A Git that ends without a word of complaint is named by how it ended.
    #[cfg(unix)]
    #[test]
    fn a_silent_failure_says_how_it_ended() {
        let mut killed = Command::new("/bin/sh");
        killed.args(["-c", "kill -KILL $$"]);
        let why = run(&mut killed, None).unwrap_err().to_string();
        assert!(why.contains("signal: 9"), "{why}");
    }
}
