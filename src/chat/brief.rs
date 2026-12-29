//! What an agent is sent to catch it up on what it missed: written from the
//! chat's record, with no model.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::Chat;
use super::call::on_one_line;
use super::changes;
use super::handoff::Change;
use super::record::Entry;
use super::screen::{Screen, lines};
use super::seats::{Seat, Seen};
use crate::snapshots::git::uncommitted;
use crate::text::printable;

/// The most lines of one list a hand-over holds.
const BRIEFED: usize = 50;

/// What stands for the name of a file that is not to be named.
const PRIVATE: &str = "a private or Git-ignored file, not named here";

impl Chat<'_> {
    /// What `seat` would be sent to catch up on what it missed: built from
    /// the record, with no model. None when it has missed nothing.
    pub(super) fn hand_over(&self, seat: &Seat) -> Option<String> {
        self.hand_over_to(&seat.standing.seen, None)
    }

    /// What an agent that knows `seen` of the chat would be sent to catch
    /// up, `again` being the hand-off whose message would then be sent to it
    /// once more. ⚠ Printable as it is: what is shown is what is sent.
    pub(super) fn hand_over_to(&self, seen: &Seen, again: Option<&Change>) -> Option<String> {
        let told = |index: usize| {
            // The message sent again comes after this, and once.
            seen.own.contains(&index) || again.is_some_and(|change| change.tried(index))
        };
        let missed: Vec<_> = self
            .record
            .entries
            .iter()
            .enumerate()
            .skip(seen.through)
            .filter(|(index, _)| !told(*index))
            .map(|(_, entry)| entry)
            .collect();
        let uncertain = again.is_some_and(Change::unknown);
        if missed.is_empty() && !uncertain {
            return None;
        }
        let mut text = String::from(
            "(From Telmoni, the terminal chat you are in. What was said and done in it that \
             this session of yours did not see is below, told to you: other agents' work is \
             theirs, not yours. A line behind > is quoted. The developer's message follows this \
             note.)\n",
        );
        if uncertain {
            text.push_str(
                "\nThe developer's message may have reached you before: it was sent, and how far \
                 it got is not known. Check what is already done before doing it again.\n",
            );
        }
        if missed.is_empty() {
            return Some(text);
        }
        if seen.nothing()
            && let Some(task) = self.task(told)
        {
            text.push_str(&task);
        }
        text.push_str(if seen.nothing() {
            "\nWhat has happened in the chat, in order:\n"
        } else {
            "\nWhat happened since you last spoke, in order:\n"
        });
        let named = missed.iter().filter_map(|entry| match entry {
            Entry::Told(told) => Some(told.names.iter().cloned()),
            _ => None,
        });
        let private = self.files.private_of(named.flatten().collect());
        text.push_str(&happened(&missed, &private));
        let (mut files, mut unsaid) = (BTreeMap::new(), BTreeMap::new());
        let mut turn = 0;
        for entry in &self.record.entries {
            match entry {
                Entry::Developer { .. } => turn += 1,
                Entry::Agent {
                    by,
                    files: said,
                    unsaid: others,
                    ..
                } => {
                    for file in said {
                        let back = self.files.went_back(turn, Path::new(file));
                        list(&mut files, (file, by), back);
                    }
                    for (how, path) in others {
                        let back = self.files.is_back(turn, path);
                        list(&mut unsaid, (*how, path, by), back);
                    }
                }
                Entry::Told(_) => {}
            }
        }
        text.push_str(&some_of(
            "Files the agents changed in this chat; read them in the checkout:",
            &in_order(files),
            // ⚠ The next agent is told to read these: one that may hold a
            // secret, or that Git ignores, is told of and never named.
            |((file, by), back)| match self.files.private(Path::new(file)) {
                true => format!("- {PRIVATE} (by {by})"),
                // ⚠ On one line, or a name could be a line of its own.
                false => format!("- {} (by {by}{})", on_one_line(file), since(*back)),
            },
        ));
        text.push_str(&some_of(
            "Files that changed while an agent worked, in ways it did not report: a command it \
             ran, the developer or another program may have changed them:",
            &in_order(unsaid),
            |((how, path, by), back)| match self.files.private(path) {
                true => format!("- {PRIVATE} (while {by} worked)"),
                false => format!(
                    "- {} (while {by} worked{})",
                    changes::told(*how, path),
                    since(*back)
                ),
            },
        ));
        text.push_str(&some_of(
            "Uncommitted changes in the checkout now (git status --short, but for private files):",
            &uncommitted(self.place.cwd, self.files.environment()),
            String::clone,
        ));
        if let Some(path) = &self.record.path {
            text.push_str(&format!(
                "\nThe whole chat is in {}, one JSON object a line, every turn signed. Read it \
                 when you need an earlier turn rather than guessing; what was decided there \
                 stands unless the developer reopens it.\n",
                path.display()
            ));
        }
        Some(lines(&text))
    }

    /// The task as the developer first put it, as an agent new to the chat
    /// is told it: none before their first message, or where it is `told`.
    fn task(&self, told: impl Fn(usize) -> bool) -> Option<String> {
        let mut entries = self.record.entries.iter().enumerate();
        let first = entries.find_map(|(index, entry)| match entry {
            Entry::Developer { text, .. } => Some((index, text)),
            _ => None,
        });
        let (_, text) = first.filter(|(index, _)| !told(*index))?;
        Some(format!(
            "\nThe task, as the developer first put it:\n{}\n",
            cut(text, 2_000)
        ))
    }

    /// Shows what the agent `rest` names would be sent if the chat moved to
    /// it now.
    pub(super) fn brief(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        // What changed in the files outside a turn is part of what is sent.
        self.look(screen)?;
        let name = rest.trim();
        let (slot, called) = if name.is_empty() {
            (Some(self.current), String::new())
        } else {
            match self.resolve(screen, name)? {
                Some(target) => (self.slot_of(&target.id), target.name),
                None => return Ok(()),
            }
        };
        let unseen = Seen::default();
        let (seen, title) = match slot.and_then(|slot| self.seat(slot).ok()) {
            Some(seat) => (&seat.standing.seen, seat.title.clone()),
            // Not started yet: it would be told of everything.
            None => (&unseen, called),
        };
        match self.hand_over_to(seen, None) {
            Some(hand_over) => {
                screen.shown(&format!("{} would be sent:", printable(&title)), &hand_over)
            }
            None => screen.aside(&format!("({} has missed nothing)", printable(&title))),
        }
    }
}

/// At most `limit` characters of `text`, saying when more was left out.
pub(super) fn cut(text: &str, limit: usize) -> String {
    let mut kept: String = text.chars().take(limit).collect();
    if text.chars().nth(limit).is_some() {
        kept.push_str(" […cut; the whole of it is in the chat's record]");
    }
    kept
}

/// `text`, an agent's, with each of its lines marked as said by one: ⚠ a line
/// could be made to read as what the developer said, or the hand-over.
fn quote(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(|line| format!("> {line}")).collect();
    lines.join("\n")
}

/// `entries` in order as an agent is told them, a line each, and the last
/// answer among them in full: a turn that failed with nothing said is none.
/// None names a file that is `private` by now.
fn happened(entries: &[&Entry], private: &BTreeSet<PathBuf>) -> String {
    let last = entries
        .iter()
        .rposition(|entry| matches!(entry, Entry::Agent { silent: false, .. }));
    let mut text = String::new();
    for (at, entry) in entries.iter().enumerate() {
        match entry {
            Entry::Developer { to, text: said } => {
                text.push_str(&format!("- The developer, to {to}: {}\n", cut(said, 600)));
            }
            Entry::Agent {
                by,
                text: said,
                silent: true,
                ..
            } => {
                let nothing = format!("- {by} said nothing {}", on_one_line(said.trim()));
                text.push_str(&format!("{}\n", nothing.trim_end()));
            }
            Entry::Agent { by, text: said, .. } if Some(at) == last => {
                text.push_str(&format!(
                    "- {by} answered, in full:\n{}\n",
                    quote(&cut(said, 8_000))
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
            Entry::Told(told) => {
                let line = match told.names.is_disjoint(private) {
                    true => &told.line,
                    false => &told.unnamed,
                };
                text.push_str(&format!("- {}\n", cut(line, 2_000)));
            }
        }
    }
    text
}

/// Puts `change`, a file and who changed it, in `files` once, with where it
/// came among them and whether all they did to it was put `back`. ⚠ It is
/// looked up, not held against each of the others: a turn can change
/// thousands of files, and every hand-over lists what all turns changed.
fn list<T: Ord>(files: &mut BTreeMap<T, (usize, bool)>, change: T, back: bool) {
    let next = files.len();
    let (_, all) = files.entry(change).or_insert((next, true));
    *all &= back;
}

/// `files` in the order they were listed, each with whether it was put back.
fn in_order<T>(files: BTreeMap<T, (usize, bool)>) -> Vec<(T, bool)> {
    let mut files: Vec<(T, (usize, bool))> = files.into_iter().collect();
    files.sort_by_key(|(_, (at, _))| *at);
    let files = files.into_iter().map(|(file, (_, back))| (file, back));
    files.collect()
}

/// What is said of a change that was put `back`.
fn since(back: bool) -> &'static str {
    if back { "; put back since" } else { "" }
}

/// The first of `files` as a hand-over lists them under `heading`, each in
/// the line `told` gives, and once; and how many more there are. Nothing
/// where there are none.
fn some_of<T: Ord>(heading: &str, files: &[T], told: impl Fn(&T) -> String) -> String {
    let mut known = BTreeSet::new();
    let once: Vec<&T> = files.iter().filter(|file| known.insert(*file)).collect();
    if once.is_empty() {
        return String::new();
    }
    let mut lines = vec![heading.to_owned()];
    for file in once.iter().take(BRIEFED) {
        let line = told(file);
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    if once.len() > BRIEFED {
        lines.push(format!("(and {} more)", once.len() - BRIEFED));
    }
    format!("\n{}\n", lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    /// A list says each thing once, and how many it leaves out.
    #[test]
    fn a_long_list_is_cut_short_and_says_so() {
        let rows = |many: usize| -> Vec<String> { (0..many).map(|n| format!("- {n}")).collect() };
        let listed = |rows: &[String]| some_of("Files:", rows, String::clone);
        assert_eq!(listed(&[]), "");
        let twice = [rows(BRIEFED), rows(BRIEFED)].concat();
        let whole = listed(&twice);
        assert_eq!(whole, format!("\nFiles:\n{}\n", rows(BRIEFED).join("\n")));
        assert_eq!(listed(&rows(BRIEFED + 2)), format!("{whole}(and 2 more)\n"));
        // Files told alike are told in one line, and no more are asked about
        // than are listed.
        let asked = std::cell::Cell::new(0);
        let alike = some_of("Files:", &rows(BRIEFED + 2), |row| {
            asked.set(asked.get() + 1);
            match row.len() {
                3 => "- one".to_owned(),
                _ => "- two".to_owned(),
            }
        });
        assert_eq!(alike, "\nFiles:\n- one\n- two\n(and 2 more)\n");
        assert_eq!(asked.get(), BRIEFED);
    }

    thread_local! {
        /// How often one file was held against another, in this test.
        static COMPARED: Cell<usize> = const { Cell::new(0) };
    }

    /// A file that counts each time it is held against another.
    struct Counted(usize);

    impl PartialEq for Counted {
        fn eq(&self, other: &Self) -> bool {
            COMPARED.set(COMPARED.get() + 1);
            self.0 == other.0
        }
    }

    impl Eq for Counted {}

    impl PartialOrd for Counted {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }

    impl Ord for Counted {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            COMPARED.set(COMPARED.get() + 1);
            self.0.cmp(&other.0)
        }
    }

    /// ⚠ A turn can change thousands of files, and each hand-over lists what
    /// all turns changed: holding every file against all the others kept a
    /// chat from taking a line for seconds. Each is held against a few
    /// hundred at most.
    #[test]
    fn thousands_of_files_are_listed_without_holding_each_against_all() {
        let many = 5_000;
        let mut files = Default::default();
        for turn in 0..2 {
            for file in 0..many {
                list(&mut files, Counted(file), turn == 0);
            }
        }
        let files: Vec<(Counted, bool)> = (0..many).map(|file| (Counted(file), false)).collect();
        let listed = some_of("Files:", &files, |(file, _)| format!("- {}", file.0));
        assert!(listed.ends_with(&format!("(and {} more)\n", many - BRIEFED)));
        assert!(COMPARED.get() < 500 * many, "{}", COMPARED.get());
    }

    /// Files are listed in the order they first came, whatever their names,
    /// and one is put back only where all that was done to it is.
    #[test]
    fn files_keep_their_order_and_are_back_only_where_all_of_it_is() {
        let mut files = BTreeMap::new();
        for (file, back) in [
            ("b", true),
            ("a", true),
            ("b", false),
            ("c", false),
            ("a", true),
        ] {
            list(&mut files, file, back);
        }
        assert_eq!(in_order(files), [("b", false), ("a", true), ("c", false)]);
    }
}
