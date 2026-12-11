//! The saved login: in the macOS Keychain on a Mac, else in a credentials
//! file only its owner can read.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::config::saved_endpoint;
use crate::transport::{REDACTED, loggable_url};

/// Seconds since the Unix epoch, as the credentials file keeps time.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

/// No saved login to act with.
#[derive(Debug)]
pub struct NotSignedIn;

impl std::fmt::Display for NotSignedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Not signed in. Sign in with telmoni login.")
    }
}

impl std::error::Error for NotSignedIn {}

/// The platform refused the saved login: the session expired, or was signed
/// out. The saved copy is deleted, since nothing revives it.
#[derive(Debug)]
pub struct SessionEnded {
    /// Where the session was: deleted with it, so the way back names it.
    pub endpoint: String,
}

impl std::fmt::Display for SessionEnded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Your session has ended. Sign in again with telmoni login --endpoint {}.",
            loggable_url(&self.endpoint)
        )
    }
}

impl std::error::Error for SessionEnded {}

/// The saved login: a CLI session from `telmoni login`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    /// Endpoint the session was made against.
    pub endpoint: String,
    /// The session's token.
    pub token: String,
    /// Last updated timestamp in Unix seconds.
    pub updated_at: i64,
}

/// ⚠ By hand, not derived: a derived `Debug` would print the token.
impl std::fmt::Debug for SavedSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            endpoint,
            token: _,
            updated_at,
        } = self;
        f.debug_struct("SavedSession")
            .field("endpoint", endpoint)
            .field("token", &REDACTED)
            .field("updated_at", updated_at)
            .finish()
    }
}

impl SavedSession {
    /// `token`, a session made against `endpoint`, as saved now.
    pub fn new(endpoint: String, token: String) -> Self {
        Self {
            endpoint,
            token,
            updated_at: unix_now(),
        }
    }
}

/// Where the saved login is kept: on a Mac, the macOS Keychain, with the
/// credentials file for when the Keychain refuses; elsewhere the file alone.
#[derive(Debug, Clone)]
pub struct CredentialsStore {
    /// Path to credentials file, and on a Mac the name of its Keychain item.
    pub path: PathBuf,
    /// Whether the Keychain is tried before the file. Only the binary's own
    /// store tries it, so no suite reads or writes a person's Keychain.
    keychain: bool,
    /// Whether the Keychain may put up a dialog.
    may_ask: bool,
}

/// Both copies must be identifiable before removing a session used for a request.
struct CredentialCopies {
    keychain: Result<Option<SavedSession>, &'static str>,
    file: Result<Option<SavedSession>, &'static str>,
}

impl CredentialCopies {
    fn latest(self) -> Option<SavedSession> {
        match (self.keychain.ok().flatten(), self.file.ok().flatten()) {
            (Some(keychain), Some(file)) if file.updated_at >= keychain.updated_at => Some(file),
            (Some(keychain), _) => Some(keychain),
            (None, file) => file,
        }
    }

    fn should_clear(self, expected: Option<&SavedSession>) -> Result<bool> {
        if expected.is_some()
            && let Some(origin) = self.keychain.as_ref().err().or(self.file.as_ref().err())
        {
            anyhow::bail!(
                "could not verify the saved login in {origin}; the local credentials were left in place"
            );
        }
        Ok(match (self.latest(), expected) {
            (Some(now), Some(old)) => now.endpoint == old.endpoint && now.token == old.token,
            (None, None) => true,
            _ => false,
        })
    }
}

impl CredentialsStore {
    /// A store that keeps the credentials in the file at `path` alone.
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            keychain: false,
            may_ask: false,
        }
    }

    /// The store the binary runs with. On macOS the credentials go to the
    /// Keychain, in an item named for `path`, so a run under another home
    /// keeps an item of its own; the file at `path` holds them only while
    /// the Keychain refuses, as a locked one over SSH does. Elsewhere the
    /// file alone: the CLI runs in containers and on CI runners, which have
    /// no keychain to ask.
    ///
    /// `may_ask` says a person is there to answer the Keychain's dialogs:
    /// the one that unlocks it, and the one that lets a rebuilt binary read
    /// the item an older build saved. ⚠ Without one, a dialog never returns
    /// and the command hangs (a macOS CI runner has a screen and no one at
    /// it), so a dialog the Keychain would need is a refusal instead, as
    /// over SSH, and the file stands in.
    pub fn system(path: PathBuf, may_ask: bool) -> Self {
        Self {
            path,
            keychain: cfg!(target_os = "macos"),
            may_ask,
        }
    }

    /// A separate inode survives replacement or removal of the credentials file.
    fn lock(&self) -> Result<std::fs::File> {
        private_parent(&self.path)?;
        let path = self.path.with_added_extension("lock");
        let file = private_file()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|err| io_step("opening", &path, err))?;
        file.lock().map_err(|err| io_step("locking", &path, err))?;
        Ok(file)
    }

    /// Loads the saved credentials, if any. Nothing saved reads as not
    /// signed in; a copy that is there but cannot be read says so on stderr
    /// first, since the person did sign in once and has to again. With a
    /// copy in the Keychain and one in the file, which a save the Keychain
    /// refused left, the newer is read.
    pub fn load(&self) -> Option<SavedSession> {
        self.read(true).latest()
    }

    /// The Keychain's copy and the file's; `notes` says whether a copy that
    /// cannot be read, or a Keychain that did not answer, is said so.
    fn read(&self, notes: bool) -> CredentialCopies {
        let mut unanswered = None;
        let in_keychain = if self.keychain {
            match keychain::read(&self.path, self.may_ask) {
                Ok(Some(content)) => parse(&content, "the Keychain", notes)
                    .map(Some)
                    .ok_or("the Keychain"),
                Ok(None) => {
                    debug!("no credentials in the Keychain");
                    Ok(None)
                }
                Err(err) => {
                    debug!(%err, "the Keychain could not be read");
                    unanswered = Some(err.to_string());
                    Err("the Keychain")
                }
            }
        } else {
            Ok(None)
        };
        let in_file = self.load_file(notes);
        if notes
            && !matches!(in_file, Ok(Some(_)))
            && let Some(err) = unanswered
        {
            eprintln!(
                "note: the Keychain did not answer ({err}), so a login saved there is not read"
            );
        }
        CredentialCopies {
            keychain: in_keychain,
            file: in_file,
        }
    }

    fn load_file(&self, notes: bool) -> Result<Option<SavedSession>, &'static str> {
        let path = self.path.display();
        if absent(&self.path) {
            debug!(%path, "no credentials file");
            return Ok(None);
        }
        match std::fs::read_to_string(&self.path) {
            Ok(content) => parse(&content, "the credentials file", notes)
                .map(Some)
                .ok_or("the credentials file"),
            Err(err) => {
                debug!(%path, %err, "the credentials file cannot be read");
                if notes {
                    eprintln!("{UNREADABLE}");
                }
                Err("the credentials file")
            }
        }
    }

    /// Saves the credentials: to the Keychain where there is one that
    /// answers, deleting the file a refused save left; else to the file.
    pub fn save(&self, session: &SavedSession) -> Result<()> {
        self.replace(session).map(drop)
    }

    /// The previous session must be read under the same lock as its replacement.
    pub(crate) fn replace(&self, session: &SavedSession) -> Result<Option<SavedSession>> {
        let _lock = self.lock()?;
        remove_stale_siblings(&self.path);
        let previous = self.read(false).latest();
        // The two backends can both hold a login when the Keychain refuses a write.
        let mut next = session.clone();
        if self.keychain
            && let Some(old) = &previous
        {
            next.updated_at = next.updated_at.max(old.updated_at.saturating_add(1));
        }
        let json = serde_json::to_string_pretty(&next).context("serializing credentials")?;
        if self.keychain {
            match keychain::write(&self.path, &json, self.may_ask) {
                Ok(()) => {
                    debug!("credentials saved to the Keychain");
                    // An older copy, as secret as this one, would otherwise
                    // stay readable on disk.
                    if let Err(err) = remove_if_present(&self.path) {
                        eprintln!(
                            "note: an older copy of the credentials is still at {} ({err}); \
                             delete it",
                            self.path.display()
                        );
                    }
                    return Ok(previous);
                }
                Err(err) => {
                    debug!(%err, "the Keychain refused the credentials");
                    if !self.path.exists() {
                        eprintln!(
                            "note: the Keychain refused the credentials ({err}); they are kept \
                             in {} instead",
                            self.path.display()
                        );
                    }
                }
            }
        }
        write_replacing(&self.path, json.as_bytes(), 0o600)?;
        debug!(path = %self.path.display(), "credentials saved");
        Ok(previous)
    }

    /// Deletes the saved credentials, from the Keychain and the file both.
    /// One already gone is fine; one that cannot be deleted is an error,
    /// since the token it holds still signs in.
    pub fn clear(&self) -> Result<()> {
        let _lock = self.lock()?;
        self.clear_locked()
    }

    /// A later sign-in may have replaced the session while the request was
    /// in flight, so only `expected` is deleted, or with none expected, what
    /// cannot be read; whether anything was.
    pub(crate) fn clear_if_current(&self, expected: Option<&SavedSession>) -> Result<bool> {
        // A store with no entry needs no cleanup, even in a read-only home.
        if expected.is_none() && self.holds_nothing() {
            return Ok(false);
        }
        let _lock = self.lock()?;
        let clear = self.read(false).should_clear(expected)?;
        if clear {
            self.clear_locked()?;
        }
        Ok(clear)
    }

    /// Only what is known: a Keychain that does not answer may hold a login,
    /// and a copy a killed run left is one.
    fn holds_nothing(&self) -> bool {
        (!self.keychain || matches!(keychain::read(&self.path, self.may_ask), Ok(None)))
            && absent(&self.path)
            && stale_siblings(&self.path).next().is_none()
    }

    fn clear_locked(&self) -> Result<()> {
        remove_stale_siblings(&self.path);
        let mut kept = Vec::new();
        if self.keychain {
            match keychain::delete(&self.path, self.may_ask) {
                Ok(()) => debug!("credentials deleted from the Keychain"),
                Err(err) => kept.push(format!("the Keychain item: {err}")),
            }
        }
        match remove_if_present(&self.path) {
            Ok(()) => debug!(path = %self.path.display(), "credentials file deleted"),
            Err(err) => kept.push(format!(
                "the credentials file {}: {err}",
                self.path.display()
            )),
        }
        if kept.is_empty() {
            Ok(())
        } else {
            Err(anyhow::anyhow!("deleting {}", kept.join("; ")))
        }
    }
}

/// What a saved copy that cannot be read says, never quoting it.
const UNREADABLE: &str = "note: the saved credentials cannot be read; sign in again";

/// Whether nothing is at `path`, a dangling link counted as something.
fn absent(path: &Path) -> bool {
    matches!(path.symlink_metadata(), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
}

/// The credentials `content`, from `origin`, holds; none for a copy that
/// does not parse or lacks what it signs in with, said on stderr when `notes`.
fn parse(content: &str, origin: &str, notes: bool) -> Option<SavedSession> {
    let mut creds = match serde_json::from_str::<SavedSession>(content) {
        Ok(creds) => creds,
        Err(err) => {
            // ⚠ Where, never the error's own text: serde quotes the value it
            // choked on, and in these credentials that can be the token.
            debug!(
                origin,
                category = ?err.classify(),
                line = err.line(),
                column = err.column(),
                "the saved credentials do not parse"
            );
            if notes {
                eprintln!("{UNREADABLE}");
            }
            return None;
        }
    };
    creds.endpoint = match saved_endpoint(&creds.endpoint) {
        Ok(endpoint) => endpoint,
        Err(why) => {
            debug!(origin, %why, "unusable saved endpoint");
            if notes {
                eprintln!(
                    "note: the endpoint in {origin} {why}. Revoke the old CLI session on your Privacy page and sign in again."
                );
            }
            return None;
        }
    };
    debug!(origin, "credentials read");
    Some(creds)
}

/// A filesystem step that failed, with its reason: `main` prints only the
/// outermost message, and an `io::Error` names no secret.
pub(crate) fn io_step(step: &str, path: &Path, err: std::io::Error) -> anyhow::Error {
    anyhow::anyhow!("{step} {}: {err}", path.display())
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

/// Writes `bytes` to `path` whole or not at all, the file created with `mode`
/// (before the umask) and any directory made for it `0700`.
///
/// ⚠ Never in place: the bytes go to a sibling created with `mode` from the
/// start, which is then renamed over the old file. So a token never sits in a
/// file anyone else can read, a crash mid-write leaves the previous file
/// whole rather than a torn one, and an older file's looser mode goes with it.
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

/// Deletes what a run killed inside [`write_replacing`] left beside `path`:
/// a copy as secret as the file. Under the store's lock, so no live write's.
fn remove_stale_siblings(path: &Path) {
    for stale in stale_siblings(path) {
        let _ = std::fs::remove_file(stale);
    }
}

/// The temporaries [`write_replacing`] names for `path`, any process's.
fn stale_siblings(path: &Path) -> impl Iterator<Item = PathBuf> {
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
                .is_some_and(|prefix| name.starts_with(prefix) && name.ends_with(".tmp"))
        })
        .map(|entry| entry.path())
}

/// Deletes the file at `path`; one already gone is no error.
fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// The Keychain's half of the store: one generic password, under the service
/// `telmoni`, its account the credentials file's path.
#[cfg(target_os = "macos")]
mod keychain {
    use std::path::Path;

    use security_framework::base::Error;
    use security_framework::os::macos::keychain::SecKeychain;
    use security_framework::passwords::{
        PasswordOptions, delete_generic_password, generic_password, set_generic_password,
    };

    const SERVICE: &str = "telmoni";

    /// `errSecItemNotFound`: no item under the service and account.
    const ITEM_NOT_FOUND: i32 = -25300;

    fn account(path: &Path) -> String {
        path.display().to_string()
    }

    /// Runs `call` with the Keychain's dialogs off unless `may_ask`, so that
    /// one it would need fails at once, `errSecInteractionNotAllowed`, rather
    /// than wait for a person who is not there. The switch is the process's
    /// own, and back on once `call` returns.
    fn with_dialogs<T>(may_ask: bool, call: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
        let _quiet = if may_ask {
            None
        } else {
            Some(SecKeychain::disable_user_interaction()?)
        };
        call()
    }

    pub(super) fn read(path: &Path, may_ask: bool) -> Result<Option<String>, Error> {
        match with_dialogs(may_ask, || {
            generic_password(PasswordOptions::new_generic_password(
                SERVICE,
                &account(path),
            ))
        }) {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(err) if err.code() == ITEM_NOT_FOUND => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub(super) fn write(path: &Path, json: &str, may_ask: bool) -> Result<(), Error> {
        with_dialogs(may_ask, || {
            set_generic_password(SERVICE, &account(path), json.as_bytes())
        })
    }

    pub(super) fn delete(path: &Path, may_ask: bool) -> Result<(), Error> {
        match with_dialogs(may_ask, || delete_generic_password(SERVICE, &account(path))) {
            Err(err) if err.code() == ITEM_NOT_FOUND => Ok(()),
            done => done,
        }
    }
}

/// No Keychain off macOS: [`CredentialsStore::system`] never tries one here,
/// and were it to, every call would refuse, so the file would be used.
#[cfg(not(target_os = "macos"))]
mod keychain {
    use std::path::Path;

    #[derive(Debug)]
    pub(super) struct NoKeychain;

    impl std::fmt::Display for NoKeychain {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("there is no Keychain on this system")
        }
    }

    pub(super) const fn read(_path: &Path, _may_ask: bool) -> Result<Option<String>, NoKeychain> {
        Err(NoKeychain)
    }

    pub(super) const fn write(_path: &Path, _json: &str, _may_ask: bool) -> Result<(), NoKeychain> {
        Err(NoKeychain)
    }

    pub(super) const fn delete(_path: &Path, _may_ask: bool) -> Result<(), NoKeychain> {
        Err(NoKeychain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    /// A readable copy cannot identify a session in the other, inaccessible backend.
    #[test]
    fn conditional_cleanup_preserves_both_copies_if_either_is_unreadable() {
        let used = SavedSession::new("https://example.test".into(), "tmc_fixture".into());
        for copies in [
            CredentialCopies {
                keychain: Err("the Keychain"),
                file: Ok(Some(used.clone())),
            },
            CredentialCopies {
                keychain: Ok(Some(used.clone())),
                file: Err("the credentials file"),
            },
        ] {
            assert!(copies.should_clear(Some(&used)).is_err());
        }
    }

    /// With a copy in each backend the newer is read, the file's on a tie.
    #[test]
    fn the_newer_of_two_copies_is_read() {
        let at = |token: &str, updated_at| SavedSession {
            endpoint: "https://example.test".into(),
            token: token.into(),
            updated_at,
        };
        for (keychain, file, read) in [(2, 1, "keychain"), (1, 2, "file"), (1, 1, "file")] {
            let copies = CredentialCopies {
                keychain: Ok(Some(at("keychain", keychain))),
                file: Ok(Some(at("file", file))),
            };
            assert_eq!(copies.latest().unwrap().token, read);
        }
    }

    /// A copy a killed run left beside the file goes with the next save or sign-out.
    #[test]
    fn a_killed_runs_copy_is_removed() {
        let dir = std::env::temp_dir().join(format!("telmoni-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = CredentialsStore::new(dir.join("credentials.json"));
        let stale = dir.join(".credentials.json.4242.tmp");
        let other = dir.join(".config.json.4242.tmp");
        let session = SavedSession::new("https://example.test".into(), "tmc_fixture".into());

        std::fs::write(&stale, "tmc_left_behind").unwrap();
        std::fs::write(&other, "{}").unwrap();
        store.save(&session).unwrap();
        assert!(!stale.exists() && other.exists());

        std::fs::write(&stale, "tmc_left_behind").unwrap();
        assert!(store.clear_if_current(Some(&session)).unwrap());
        assert!(!stale.exists() && !store.path.exists());
        assert!(!store.clear_if_current(None).unwrap());
        // With no login saved at all, as after a first login killed mid-write.
        std::fs::write(&stale, "tmc_left_behind").unwrap();
        assert!(store.clear_if_current(None).unwrap());
        assert!(!stale.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Each simultaneous login sees the one it displaced, leaving exactly one survivor.
    #[test]
    fn replacements_return_every_displaced_session_once() {
        let dir = std::env::temp_dir().join(format!("telmoni-replacements-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = CredentialsStore::new(dir.join("credentials.json"));
        let session = |index: usize| {
            SavedSession::new("https://example.test".into(), format!("tmc_test_{index}"))
        };
        store.save(&session(0)).unwrap();
        let start = Barrier::new(8);
        let mut seen = std::thread::scope(|scope| {
            let calls: Vec<_> = (1..=8)
                .map(|i| {
                    let store = store.clone();
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        store.replace(&session(i)).unwrap().unwrap().token
                    })
                })
                .collect();
            calls
                .into_iter()
                .map(|t| t.join().unwrap())
                .collect::<Vec<_>>()
        });
        seen.push(store.load().unwrap().token);
        seen.sort();
        assert_eq!(seen, (0..=8).map(|i| session(i).token).collect::<Vec<_>>());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
