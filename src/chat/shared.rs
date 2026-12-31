//! The copy of the chat that an agent can read when it needs an earlier
//! message: a file for each agent, with all that a hand-over could tell it and
//! nothing that the person keeps from it. ⚠ No agent is told of the record, nor
//! of another's copy. That is no wall: one runs as its person, and could look.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::Chat;
use super::screen::Screen;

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
    remove_copies(dir, chat, |_| true)
}

/// One unreadable copy must not prevent the others from being removed.
fn remove_copies(dir: &Path, chat: &str, remove: impl Fn(&str) -> bool) -> std::io::Result<()> {
    let agents = match std::fs::read_dir(dir) {
        Ok(agents) => agents,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(why) => return Err(why),
    };
    let remove_one = |agent: std::fs::DirEntry| {
        if let Some(id) = agent.file_name().to_str()
            && remove(id)
            && agent.file_type()?.is_dir()
            && let Some(path) = copy_in(dir, id, chat)
        {
            erase(&path)?;
        }
        Ok(())
    };
    let mut result = Ok(());
    for agent in agents {
        result = result.and(agent.and_then(remove_one));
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
    /// cannot be, none is left that says something else.
    pub(super) fn share(&self, id: &str) {
        if let Some(path) = self.copy_of(id)
            && write(&path, &self.as_read_by(id)).is_err()
        {
            let _ = erase(&path);
        }
    }

    /// Writes anew each copy there is, as what they may hold has changed. ⚠ One
    /// that can be neither written nor deleted still holds what is now kept
    /// from its agent, which the person has to know.
    pub(super) fn shared_again(&self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let seated = self.seats.iter().map(|seat| seat.id.as_str());
        let added = self.place.agents.iter().map(|(id, _)| id.as_str());
        let ids: std::collections::BTreeSet<&str> = seated.chain(added).collect();
        for id in ids {
            let Some(path) = self
                .copy_of(id)
                .filter(|path| path.is_file() || begun(path).is_file())
            else {
                continue;
            };
            let written = write(&path, &self.as_read_by(id));
            if let Err(why) = written.or_else(|_| erase(&path)) {
                screen.aside(&format!(
                    "(⚠ the copy of the chat that {} can read is as it was: {}: {why})",
                    self.title_of(id),
                    path.display()
                ))?;
            }
        }
        Ok(())
    }

    /// Also check on reopen in case the chat ended between recording an
    /// exclusion and updating the copies. Give absent agents no new text.
    pub(super) fn apply_exclusions(&self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let Some(dir) = &self.place.shared else {
            return Ok(());
        };
        let hidden = &self.record.hidden;
        let numbers = hidden.numbers();
        if numbers.is_empty() {
            return Ok(());
        }
        let absent = |id: &str| {
            self.slot_of(id).is_none()
                && !self.place.agents.iter().any(|(other, _)| other == id)
                && numbers.iter().any(|number| hidden.from(*number, id))
        };
        if let Err(why) = remove_copies(dir, self.place.thread, absent) {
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
