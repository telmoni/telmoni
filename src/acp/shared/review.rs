//! A reviewer works in a private copy of the working files, made before its
//! adapter starts: what it writes lands there.
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Context, Result, anyhow};
use nix::libc;

use crate::checkout;
use crate::storage::{delete_tree, fresh_dir};

/// How a copy's folder is named under `/tmp`, and the copy inside it.
const PREFIX: &str = "telmoni-review";
const TREE: &str = "tree";

#[derive(Debug)]
pub(in crate::acp) struct Review(PathBuf);

impl Drop for Review {
    fn drop(&mut self) {
        // A reviewer may leave folders it made read-only.
        let _ = delete_tree(&self.0);
    }
}

impl Review {
    pub(in crate::acp) fn new() -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let review = Self(fresh_dir(Path::new("/tmp"), PREFIX, &NEXT)?);
        fs::create_dir(review.0.join(TREE))?;
        Ok(review)
    }

    /// The copy, where the reviewer is started.
    pub(in crate::acp) fn tree(&self) -> PathBuf {
        self.0.join(TREE)
    }

    pub(in crate::acp) fn copy_working_files(
        &self,
        cwd: &Path,
        git_environment: &[(&str, OsString)],
        cancelled: &AtomicBool,
    ) -> Result<()> {
        check_cancelled(cancelled)?;
        let cwd = cwd.canonicalize()?;
        let top = File::open(&cwd)?;
        let open = format!("/proc/self/fd/{}", top.as_raw_fd());
        let files = checkout::run(&mut checkout::listing(open, git_environment), None)
            .map_err(|why| anyhow!("a review needs a Git working directory: {why:#}"))?;
        let tree = self.tree();
        for name in checkout::names(&files) {
            check_cancelled(cancelled)?;
            let name = Path::new(OsStr::from_bytes(name));
            if name.components().all(shareable) {
                copy_file(&top, name, &tree, cancelled)
                    .with_context(|| format!("copying {} for review", name.display()))?;
            }
        }
        Ok(())
    }
}

/// The file a reviewer names by its place in a copy, as the folder has it.
pub(in crate::acp) fn copied(path: &Path) -> Option<&Path> {
    let mut parts = path.strip_prefix("/tmp").ok()?.components();
    let folder = parts.next()?.as_os_str().to_str()?;
    (folder.starts_with(PREFIX) && parts.next()?.as_os_str() == TREE).then_some(parts.as_path())
}

fn shareable(component: Component<'_>) -> bool {
    let Component::Normal(name) = component else {
        return false;
    };
    !checkout::secret(name.as_bytes())
        && !matches!(name.as_bytes(), b".git" | b"scratch" | b"target")
}

pub(in crate::acp) fn check_cancelled(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::Acquire) {
        return Err(io::Error::other("review stopped"));
    }
    Ok(())
}

fn copy_file(
    top: &File,
    relative: &Path,
    destination: &Path,
    cancelled: &AtomicBool,
) -> io::Result<()> {
    let mut dir = top.try_clone()?;
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        let path = Path::new("/proc/self/fd")
            .join(dir.as_raw_fd().to_string())
            .join(part.as_os_str());
        // Pin the inode before checking its type so a concurrent rename cannot substitute a link or device.
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        let meta = file.metadata()?;
        if parts.peek().is_some() {
            if !meta.is_dir() {
                return Ok(());
            }
            dir = file;
        } else if meta.is_file() && meta.nlink() == 1 {
            let path = destination.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let src = File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
            let mut dst = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600 | (meta.mode() & 0o100))
                .open(path)?;
            let mut source = src.take(meta.len());
            let mut buf = [0; 32768];
            while source.limit() > 0 {
                check_cancelled(cancelled)?;
                let n = source.read(&mut buf)?;
                if n == 0 {
                    return Err(io::Error::other(
                        "a working file changed during the review copy",
                    ));
                }
                dst.write_all(
                    buf.get(..n)
                        .ok_or_else(|| io::Error::other("invalid read length"))?,
                )?;
            }
            let after = file.metadata()?;
            if (meta.len(), meta.mtime(), meta.mtime_nsec())
                != (after.len(), after.mtime(), after.mtime_nsec())
            {
                return Err(io::Error::other(
                    "a working file changed during the review copy",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::checkout::GIT;

    #[test]
    fn a_working_file_that_cannot_be_copied_is_named() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let temp = Command::new("/usr/bin/mktemp")
            .args(["-d", "/tmp/telmoni-review-test-XXXXXXXX"])
            .output()?;
        assert!(temp.status.success());
        let root = Review(PathBuf::from(std::str::from_utf8(&temp.stdout)?.trim()));
        let work = root.0.join("repo");
        fs::create_dir(&work)?;
        let made = Command::new(GIT)
            .env_clear()
            .current_dir(&work)
            .args(["init", "-q"])
            .output()?;
        assert!(made.status.success());
        fs::write(work.join("locked"), "kept from its owner")?;
        fs::set_permissions(work.join("locked"), fs::Permissions::from_mode(0o000))?;
        let copied = Review::new()?.copy_working_files(
            &work,
            &[("HOME", root.0.clone().into_os_string())],
            &AtomicBool::new(false),
        );
        // One who may read any file copies this one too.
        if File::open(work.join("locked")).is_err() {
            let why = format!("{:#}", copied.unwrap_err());
            assert!(why.starts_with("copying locked for review: "), "{why}");
        }
        Ok(())
    }

    #[test]
    fn a_reviewer_is_given_a_copy_and_what_it_writes_stays_there() -> Result<()> {
        use std::os::unix::fs::symlink;
        let temp = Command::new("/usr/bin/mktemp")
            .args(["-d", "/tmp/telmoni-review-test-XXXXXXXX"])
            .output()?;
        assert!(temp.status.success());
        let root = Review(PathBuf::from(std::str::from_utf8(&temp.stdout)?.trim()));
        let work = root.0.join("repo");
        fs::create_dir(&work)?;
        let git = |args: &[&str]| -> Result<()> {
            assert!(
                Command::new(GIT)
                    .env_clear()
                    .current_dir(&work)
                    .args(args)
                    .output()?
                    .status
                    .success()
            );
            Ok(())
        };
        git(&["init", "-q"])?;
        fs::write(work.join("tracked"), "staged")?;
        git(&["add", "tracked"])?;
        fs::write(work.join("tracked"), "current")?;
        fs::write(work.join("untracked"), "new")?;
        fs::write(work.join(".gitignore"), "ignored\n")?;
        fs::write(work.join("ignored"), "private")?;
        fs::write(work.join(".env.example"), "example")?;
        fs::write(root.0.join("outside"), "private")?;
        symlink(root.0.join("outside"), work.join("link"))?;
        fs::hard_link(root.0.join("outside"), work.join("hard-link"))?;

        let config = root.0.join("config");
        fs::create_dir_all(config.join("git"))?;
        fs::write(config.join("git/ignore"), "globally-ignored\n")?;
        fs::write(work.join("globally-ignored"), "private")?;
        let review = Review::new()?;
        review.copy_working_files(
            &work,
            &[
                ("HOME", root.0.clone().into_os_string()),
                ("XDG_CONFIG_HOME", config.into_os_string()),
            ],
            &AtomicBool::new(false),
        )?;
        let tree = review.0.join("tree");
        assert_eq!(fs::read_to_string(tree.join("tracked"))?, "current");
        assert_eq!(fs::read_to_string(tree.join("untracked"))?, "new");
        for hidden in [
            "link",
            "hard-link",
            ".git",
            "ignored",
            "globally-ignored",
            ".env.example",
        ] {
            assert!(!tree.join(hidden).exists());
        }
        let wrote = Command::new("/bin/sh")
            .args(["-ec", "echo changed > tracked; echo new > new-file"])
            .current_dir(&tree)
            .status()?;
        assert!(wrote.success());
        assert_eq!(
            copied(&tree.join("sub/a.txt")),
            Some(Path::new("sub/a.txt"))
        );
        assert_eq!(copied(&work.join("tracked")), None);
        assert_eq!(fs::read_to_string(work.join("tracked"))?, "current");
        assert!(!work.join("new-file").exists());
        Ok(())
    }
}
