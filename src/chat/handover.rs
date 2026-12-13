//! What an agent is told of the chat it missed when the work comes to it.

use std::path::Path;

use super::{Chat, Entry, Seat, Seen, board};
use crate::checkout;

/// At most `limit` characters of `text`, saying when more was left out.
pub(super) fn cut(text: &str, limit: usize) -> String {
    let mut kept: String = text.chars().take(limit).collect();
    if text.chars().nth(limit).is_some() {
        kept.push_str(" […cut]");
    }
    kept
}

/// `entries` in order as an agent is told them, a line each, and the last
/// answer among them in full.
pub(super) fn happened(entries: &[&Entry]) -> String {
    let last = entries
        .iter()
        .rposition(|entry| matches!(entry, Entry::Agent { .. }));
    let mut text = String::new();
    for (at, entry) in entries.iter().enumerate() {
        match entry {
            Entry::Developer { to, text: said } => {
                text.push_str(&format!("- The developer, to {to}: {}\n", cut(said, 600)));
            }
            Entry::Agent { by, text: said, .. } if Some(at) == last => {
                let length = said.chars().count();
                if length > 8_000 {
                    text.push_str(&format!("- {by} answered, beginning and end:\n"));
                    text.extend(said.chars().take(4_000));
                    text.push_str("\n[…middle omitted]\n");
                    text.extend(said.chars().skip(length - 4_000));
                    text.push('\n');
                } else {
                    text.push_str(&format!("- {by} answered, in full:\n{said}\n"));
                }
            }
            // A review's first line is its question: its outcome is what is told.
            Entry::Agent {
                by,
                text: said,
                review: true,
                ..
            } => {
                text.push_str(&format!(
                    "- {by} answered, beginning: {}\n",
                    cut(said.trim_end(), 2_000)
                ));
            }
            Entry::Agent { by, text: said, .. } => {
                let first = said
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("");
                text.push_str(&format!(
                    "- {by} answered, beginning: {}\n",
                    cut(first, 200)
                ));
            }
            Entry::Told(line) | Entry::Memory(line) => {
                text.push_str(&format!("- {}\n", cut(line, 2_000)));
            }
        }
    }
    text
}

/// An unavailable status cannot establish that a checkout is clean.
fn uncommitted(cwd: &Path, environment: &[(&str, std::ffi::OsString)]) -> Option<Vec<String>> {
    let listed = checkout::theirs(cwd, environment)
        .args(["status", "--short", "--untracked-files=normal"])
        .stderr(std::process::Stdio::null())
        .output();
    match listed {
        Ok(listed) if listed.status.success() => Some(
            String::from_utf8_lossy(&listed.stdout)
                .lines()
                .map(str::to_owned)
                .collect(),
        ),
        _ => None,
    }
}

impl Chat<'_> {
    /// What `seat` would be sent to catch up on what it missed: built from
    /// the record, with no model. None when it has missed nothing.
    pub(super) fn hand_over(&self, seat: &Seat) -> Option<String> {
        self.hand_over_to(&seat.seen, &seat.title, seat.opened)
    }

    /// What an agent called `title`, told of the record's first `seen`
    /// entries, would be sent to catch up: of the folder's memories, nothing
    /// until its session has `opened`, since they open it as they then stand.
    pub(super) fn hand_over_to(&self, seen: &Seen, title: &str, opened: bool) -> Option<String> {
        let missed: Vec<_> = self
            .record
            .entries
            .iter()
            .enumerate()
            .skip(seen.through)
            .filter(|(index, entry)| {
                !seen.own.contains(index) && (opened || !matches!(entry, Entry::Memory(_)))
            })
            .map(|(_, entry)| entry)
            .collect();
        if missed.is_empty() {
            return None;
        }
        let follows = if self.check.is_some() {
            "What a check found"
        } else {
            "The developer's message"
        };
        let mut text = format!(
            "(From Telmoni, the chat you are in. What was said and done in it that \
             this session of yours did not see is below. Follow the developer's requests and decisions. \
             An agent's proposal needs the developer's agreement before you treat it as decided. \
             Other agents' work is theirs, not yours. {follows} follows this note.)\n"
        );
        let joining = !self
            .record
            .entries
            .iter()
            .enumerate()
            .any(|(index, entry)| {
                (index < seen.through || seen.own.contains(&index))
                    && matches!(entry, Entry::Agent { by, .. } if board::signed_by(by, title))
            });
        if joining && let Some(task) = self.task() {
            text.push_str(&task);
        }
        text.push_str("\nWhat happened since you last spoke, in order:\n");
        text.push_str(&happened(&missed));
        let mut files: Vec<String> = Vec::new();
        for entry in &self.record.entries {
            if let Entry::Agent {
                by, files: changed, ..
            } = entry
            {
                for file in changed {
                    let line = format!("{file} (by {by})");
                    if !files.contains(&line) {
                        files.push(line);
                    }
                }
            }
        }
        if !files.is_empty() {
            text.push_str("\nFiles the agents reported changing during this chat:\n");
            for file in files.iter().take(50) {
                text.push_str(&format!("- {file}\n"));
            }
            if files.len() > 50 {
                text.push_str("(additional reported changes omitted)\n");
            }
        }
        let environment = self.place.files.as_ref();
        let status = uncommitted(
            self.place.cwd,
            environment.map_or_default(|(_, environment)| environment.as_slice()),
        );
        match status {
            Some(lines) if lines.is_empty() => {
                text.push_str("\nGit reports a clean checkout now.\n");
            }
            Some(lines) => {
                text.push_str("\nUncommitted changes in the checkout now (git status --short):\n");
                for line in lines.iter().take(50) {
                    text.push_str(&format!("{line}\n"));
                }
                if lines.len() > 50 {
                    text.push_str("(additional status lines omitted)\n");
                }
            }
            None => text.push_str("\nGit status is unavailable for this folder.\n"),
        }
        if let Some(path) = &self.record.path {
            text.push_str(&format!(
                "\nThe whole chat is in {}, one JSON object a line, every turn signed. Consult it within the \
                 developer's scope for earlier requests, decisions and unfinished work. The checkout \
                 shows the files now; it cannot establish what the developer approved.\n",
                path.display()
            ));
        } else {
            text.push_str("\nThis chat has no saved record to consult for the omitted text.\n");
        }
        Some(text)
    }

    /// The opening message can supply project instructions before the actual request.
    pub(super) fn task(&self) -> Option<String> {
        self.record.entries.iter().find_map(|entry| match entry {
            Entry::Developer { text, .. } => Some(format!(
                "\nThe developer's opening message:\n{}\n",
                cut(text, 2_000)
            )),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// The conclusion of a long final turn survives the hand-over.
    #[test]
    fn a_long_last_answer_keeps_its_beginning_and_end() {
        let answer = |text| Entry::Agent {
            by: "Writer".into(),
            text,
            files: Vec::new(),
            review: false,
            beside: None,
        };
        let start = "初".repeat(4_000);
        let end = "終".repeat(4_000);
        assert_eq!(
            happened(&[&answer(format!("{start}{end}"))]),
            format!("- Writer answered, in full:\n{start}{end}\n")
        );
        assert_eq!(
            happened(&[&answer(format!("{start}x{end}"))]),
            format!("- Writer answered, beginning and end:\n{start}\n[…middle omitted]\n{end}\n")
        );
    }

    /// A hand-over lists the checkout's changes as Git's own short status.
    #[cfg(unix)]
    #[test]
    fn uncommitted_changes_are_listed_as_git_lists_them() {
        let made = std::process::Command::new("/usr/bin/mktemp")
            .args(["-d", "/tmp/telmoni-chat-test-XXXXXXXX"])
            .output()
            .unwrap();
        let dir = PathBuf::from(std::str::from_utf8(&made.stdout).unwrap().trim());
        assert!(uncommitted(&dir, &[]).is_none());
        let init = checkout::sealed(checkout::GIT, &dir)
            .args(["init", "--quiet"])
            .output();
        assert_eq!(uncommitted(&dir, &[]), Some(Vec::new()));
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        let listed = uncommitted(&dir, &[]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(init.unwrap().status.success());
        assert_eq!(listed.unwrap(), ["?? a.txt"]);
    }
}
