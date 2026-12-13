//! Local files share the same creation, replacement and cleanup rules.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// A filesystem step that failed, with its reason: `main` prints only the
/// outermost message, and an `io::Error` names no secret.
pub(crate) fn io_step(step: &str, path: &Path, err: std::io::Error) -> anyhow::Error {
    anyhow::anyhow!("{step} {}: {err}", path.display())
}

/// Lock a stable sibling while the data file itself can be replaced.
pub(crate) fn lock_for(path: &Path) -> Result<std::fs::File> {
    private_parent(path)?;
    let lock = path.with_added_extension("lock");
    let file = private_file()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)
        .map_err(|err| io_step("opening", &lock, err))?;
    file.lock().map_err(|err| io_step("locking", &lock, err))?;
    Ok(file)
}

/// Keep a newly created configuration directory private from its first use.
fn private_parent(path: &Path) -> Result<&Path> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    private_dir(parent).map_err(|err| io_step("creating directory", parent, err))?;
    Ok(parent)
}

/// Makes `dir`, and each folder above it that is missing, its owner's alone.
/// One already there (the system temp directory, a config root) is not ours
/// to tighten.
pub(crate) fn private_dir(dir: &Path) -> std::io::Result<()> {
    let mut made = std::fs::DirBuilder::new();
    made.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut made, 0o700);
    made.create(dir)
}

/// A new folder under `under`, its owner's alone, named `<prefix>-<pid>-<n>`
/// with `n` from `next`. ⚠ Made here or not used: one found there may be another's.
pub(crate) fn fresh_dir(
    under: &Path,
    prefix: &str,
    next: &std::sync::atomic::AtomicU64,
) -> std::io::Result<PathBuf> {
    loop {
        let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = under.join(format!("{prefix}-{}-{n}", std::process::id()));
        let mut made = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut made, 0o700);
        match made.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(why) => return Err(why),
        }
    }
}

/// Opens a file its owner's alone (`0600`, before the umask) where one is made.
pub(crate) fn private_file() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// Create the sibling with its final permissions so a crash exposes neither
/// a private file nor a partial replacement.
pub(crate) fn write_replacing(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let parent = private_parent(path)?;
    let file_name = path
        .file_name()
        .context("the path has no file name")?
        .to_string_lossy();
    let tmp = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));
    // A sibling left by a crashed run of this same process id would make
    // `create_new` fail; it holds nothing worth keeping.
    let _ = std::fs::remove_file(&tmp);

    let written = (|| -> Result<()> {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
        #[cfg(not(unix))]
        let _ = mode;
        let mut file = options
            .open(&tmp)
            .map_err(|err| io_step("creating", &tmp, err))?;
        file.write_all(bytes)
            .map_err(|err| io_step("writing", &tmp, err))?;
        file.sync_all()
            .map_err(|err| io_step("flushing", &tmp, err))?;
        std::fs::rename(&tmp, path).map_err(|err| io_step("writing", path, err))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return written;
    }

    // The rename is durable only once the directory entry is on disk.
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Match the writer's PID format so cleanup spares backups.
pub(crate) fn stale_siblings(path: &Path) -> impl Iterator<Item = PathBuf> {
    let prefix = path
        .file_name()
        .map(|name| format!(".{}.", name.to_string_lossy()));
    path.parent()
        .and_then(|parent| std::fs::read_dir(parent).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(move |entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            prefix
                .as_ref()
                .and_then(|prefix| name.strip_prefix(prefix))
                .and_then(|rest| rest.strip_suffix(".tmp"))
                .is_some_and(|pid| {
                    pid.parse::<std::num::NonZeroU32>()
                        .is_ok_and(|n| n.to_string() == pid)
                })
        })
        .map(|entry| entry.path())
}

/// Deletes what a run killed inside [`write_replacing`] left beside `path`.
/// Only under the lock every writer of `path` takes, so no live write's.
pub(crate) fn remove_stale_siblings(path: &Path) {
    for stale in stale_siblings(path) {
        let _ = std::fs::remove_file(stale);
    }
}

/// Only delete after the last writer stops. A child can leave unreadable directories.
pub(crate) fn delete_tree(home: &Path) -> std::io::Result<()> {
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
        // Never change permissions through a link left by a child.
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
