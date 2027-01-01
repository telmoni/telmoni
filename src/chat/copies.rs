//! The copy of the chat that an agent can read when it needs an earlier
//! message: a file for each agent, with all that a hand-over could tell it and
//! nothing that the person keeps from it. ⚠ No agent is told of the record, nor
//! of another's copy. That is no wall: one runs as its person, and could look.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

use super::Chat;
use super::output::Output;
use crate::text::printable;

/// What ends the name of a copy.
const ENDING: &str = "md";

/// The file in `dir` that the agent `id` reads the chat `chat` in: none for an
/// id that is no name of a folder.
fn copy_in(dir: &Path, id: &str, chat: &str) -> Option<PathBuf> {
    (plain(id) && plain(chat)).then(|| dir.join(id).join(format!("{chat}.{ENDING}")))
}

/// Whether `name` can name a file, and leads to no other folder.
pub(super) fn plain(name: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    !name.is_empty() && !name.starts_with('.') && name.chars().all(fits)
}

/// Deletes every agent's copy of the chat `chat` in `dir`.
pub fn unshare(dir: &Path, chat: &str) -> std::io::Result<()> {
    each_copy(dir, chat, |_| true, erase)
}

/// Empties every agent's copy of the chat `chat` in `dir`, before any agent
/// runs: an earlier version can have left more there than one may read. The chat
/// writes each anew as it is reopened. ⚠ Where this fails one can still hold what
/// is kept from its agent, and none may be started.
pub fn blank(dir: &Path, chat: &str) -> std::io::Result<()> {
    let empties = |path: &Path| match path.is_file() {
        true => write(path, "").or_else(|_| clear(path)),
        false => clear(path),
    };
    each_copy(dir, chat, |_| true, empties)
}

/// Does `what` with the copy of the chat `chat` of each agent that is `of`
/// those. One that it fails for must not keep it from the others.
fn each_copy(
    dir: &Path,
    chat: &str,
    of: impl Fn(&str) -> bool,
    what: impl Fn(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let agents = match std::fs::read_dir(dir) {
        Ok(agents) => agents,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(why) => return Err(why),
    };
    let one = |agent: std::fs::DirEntry| {
        if let Some(id) = agent.file_name().to_str()
            && of(id)
            && agent.file_type()?.is_dir()
            && let Some(path) = copy_in(dir, id, chat)
        {
            what(&path)?;
        }
        Ok(())
    };
    let mut result = Ok(());
    for agent in agents {
        result = agent.and_then(one).and(result);
    }
    result
}

/// Where what [`write`] puts in `path` is written first.
fn begun(path: &Path) -> PathBuf {
    path.with_extension("new")
}

/// Deletes what [`write`] put in `path`, and what of it was only begun as this
/// program was cut short.
pub fn erase(path: &Path) -> std::io::Result<()> {
    let remove = |file: &Path| match std::fs::remove_file(file) {
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    };
    remove(&begun(path)).and(remove(path))
}

/// Leaves nothing in `path` to read: deleted, or emptied where its folder lets
/// nothing be deleted.
fn clear(path: &Path) -> std::io::Result<()> {
    let empties = |file: &Path| match std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(file)
    {
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(()),
        opened => opened.map(drop),
    };
    erase(path).or_else(|_| empties(&begun(path)).and(empties(path)))
}

/// Writes `text` to `path`, for its owner alone. In one step: an agent reads
/// what was there or what is, and nothing half.
pub(super) fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        crate::private_dir(dir)?;
    }
    let new = begun(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&new)?;
    file.write_all(text.as_bytes())?;
    std::fs::rename(&new, path)
}

impl Chat<'_> {
    /// Where the agent `id` reads this chat, whether that is there yet or not.
    pub(super) fn copy_of(&self, id: &str) -> Option<PathBuf> {
        copy_in(self.place.shared.as_deref()?, id, self.place.thread)
    }

    /// Writes the copy the agent `id` reads, as the chat is now. ⚠ Where it
    /// cannot be, none is left that says something else: an error means that one
    /// is, and that its agent must be sent nothing.
    pub(super) fn share(&mut self, id: &str) -> Result<()> {
        let Some(path) = self.copy_of(id) else {
            return Ok(());
        };
        let written = write(&path, &self.as_read_by(id));
        written.or_else(|_| clear(&path)).with_context(|| {
            format!(
                "it could still read what you kept from it: its copy of the chat could not be \
                 emptied: {}",
                path.display()
            )
        })
    }

    /// Has the copy that the agent `id` finds as it starts hold what it may read.
    pub(super) fn shared_first(&mut self, id: &str) -> Result<()> {
        match self.copy_of(id) {
            Some(path) if path.is_file() || begun(&path).is_file() => self.share(id),
            _ => Ok(()),
        }
    }

    /// [`Self::share`] before anything is sent to the agent `id`. Whether that can
    /// go; it is said where not.
    pub(super) fn may_read(&mut self, screen: &mut Output<'_, '_>, id: &str) -> Result<bool> {
        let Err(why) = self.share(id) else {
            return Ok(true);
        };
        screen.aside(&format!(
            "(⚠ nothing was sent to {}: {})",
            self.title_of(id),
            printable(&format!("{why:#}"))
        ))?;
        Ok(false)
    }

    /// Writes anew each copy there is, as what they may hold has changed. ⚠ One
    /// that can be neither written nor deleted still holds what is now kept
    /// from its agent, which the person has to know.
    pub(super) fn shared_again(&mut self, screen: &mut Output<'_, '_>) -> Result<()> {
        let seated = self.seats.iter().map(|seat| seat.id.clone());
        let added = self.place.agents.iter().map(|(id, _)| id.clone());
        let first = [self.place.first.to_owned()];
        let ids: std::collections::BTreeSet<String> = seated.chain(added).chain(first).collect();
        for id in ids {
            let Some(path) = self
                .copy_of(&id)
                .filter(|path| path.is_file() || begun(path).is_file())
            else {
                continue;
            };
            let written = write(&path, &self.as_read_by(&id));
            if let Err(why) = written.or_else(|_| clear(&path)) {
                screen.aside(&format!(
                    "(⚠ the copy of the chat that {} can read is as it was: {}: {why})",
                    self.title_of(&id),
                    path.display()
                ))?;
            }
        }
        Ok(())
    }

    /// Brings every copy there is in line with what its agent may read. Agents
    /// that cannot be started here get no new text: the copy of one that has
    /// what is kept from it, or is yet to be told something, is deleted.
    pub(super) fn copies_anew(&mut self, screen: &mut Output<'_, '_>) -> Result<()> {
        let Some(dir) = self.place.shared.clone() else {
            return Ok(());
        };
        let record = &self.record;
        let numbers = record.hidden.numbers();
        let absent = |id: &str| {
            id != self.place.first
                && self.slot_of(id).is_none()
                && !self.place.agents.iter().any(|(other, _)| other == id)
                && (numbers.iter().any(|number| record.hidden.from(*number, id))
                    || !record.waiting_for(id).is_empty())
        };
        if let Err(why) = each_copy(&dir, self.place.thread, absent, clear) {
            screen.aside(&format!(
                "(⚠ could not clear all old copies of the chat: {why})"
            ))?;
        }
        self.shared_again(screen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Emptied, a chat's copies are there to be written again and hold nothing,
    /// what was only begun too. Those of another chat are as they were.
    #[test]
    fn emptied_copies_hold_nothing_and_are_still_there() {
        let name = format!("telmoni-shared-{}", uuid::Uuid::now_v7());
        let dir = std::env::temp_dir().join(name);
        let [one, two, other] =
            [("a", "1"), ("b", "1"), ("a", "2")].map(|(id, chat)| copy_in(&dir, id, chat).unwrap());
        for path in [&one, &two, &other] {
            write(path, "SECRET").unwrap();
        }
        std::fs::write(begun(&one), "SECRET").unwrap();
        std::fs::remove_file(&two).unwrap();
        std::fs::write(begun(&two), "SECRET").unwrap();
        blank(&dir, "1").unwrap();
        let read = |path: &Path| std::fs::read_to_string(path).ok();
        assert_eq!(read(&one).as_deref(), Some(""));
        assert_eq!(read(&other).as_deref(), Some("SECRET"));
        for gone in [&two, &begun(&one), &begun(&two)] {
            assert_eq!(read(gone), None, "{gone:?}");
        }
        // In a folder that lets nothing come or go, each is emptied as it stands.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let folder = other.parent().unwrap();
            let mode = |mode| {
                let mode = std::fs::Permissions::from_mode(mode);
                std::fs::set_permissions(folder, mode).unwrap();
            };
            mode(0o500);
            let blanked = blank(&dir, "2");
            mode(0o700);
            blanked.unwrap();
            assert_eq!(read(&other).as_deref(), Some(""));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An id leads to no other folder.
    #[test]
    fn a_copy_is_kept_in_its_agents_folder() {
        let dir = Path::new("/shared");
        assert_eq!(
            copy_in(dir, "codex-acp", "12-3"),
            Some(PathBuf::from("/shared/codex-acp/12-3.md"))
        );
        for id in ["", "..", ".hidden", "a/b", "a b", "ü"] {
            assert_eq!(copy_in(dir, id, "12-3"), None, "{id:?}");
        }
    }
}
