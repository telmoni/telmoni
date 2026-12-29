//! The chat as it happened, kept in a file as it goes: a line of JSON for
//! each thing said or done.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use super::brief::cut;
use super::files::{Files, read_path, read_paths};
use super::handoff::Change;
use super::screen::{Screen, lines};
use super::{Chat, changes};
use crate::acp::text;
use crate::snapshots::How;

/// The most turns of a reopened chat drawn again.
const REDRAWN: usize = 6;

/// One thing that happened in the chat, as a hand-over tells it.
pub(super) enum Entry {
    Developer {
        /// The agent it went to.
        to: String,
        text: String,
    },
    Agent {
        /// The agent and model that wrote it.
        by: String,
        /// What it said, and how its turn ended when that was not by itself.
        text: String,
        /// It said nothing: its text is only how its turn ended.
        silent: bool,
        /// The files it changed, as it said.
        files: Vec<String>,
        /// How other files changed while it worked, which it did not say.
        unsaid: Vec<(How, PathBuf)>,
    },
    /// Something that happened to the files outside an agent's turn, as
    /// each agent is told it.
    Told(Told),
}

/// A line told of the files here.
pub(super) struct Told {
    pub(super) line: String,
    /// The files it names, and the line without their names: one may be
    /// private by the time an agent is told.
    pub(super) names: BTreeSet<PathBuf>,
    pub(super) unnamed: String,
}

/// The chat as it happened, for catching agents up and reopening it. ⚠ It
/// holds what the person typed: private to them, and never sent anywhere.
pub(super) struct Record {
    /// What a record reopened says of the files, until the chat takes it.
    pub(super) files: Files,
    pub(super) entries: Vec<Entry>,
    /// Whether the chat was held before: what its agents used then is not kept.
    pub(super) reopened: bool,
    pub(super) change: Option<Change>,
    recording: bool,
    file: Option<std::fs::File>,
    pub(super) path: Option<PathBuf>,
    /// Why the record stopped being written, until the person is told.
    pub(super) unwritten: Option<String>,
}

impl Record {
    /// A record written to `path`, its first line saying where the chat is
    /// held; why it is kept in memory alone, when it cannot be written.
    pub(super) fn open(path: Option<&Path>, cwd: &Path) -> (Self, Option<String>) {
        let mut record = Self {
            files: Files::default(),
            entries: Vec::new(),
            reopened: false,
            change: None,
            recording: path.is_some(),
            file: None,
            path: None,
            unwritten: None,
        };
        let Some(path) = path else {
            return (record, None);
        };
        // A record already there is a chat reopened, and goes on in place.
        let earlier = std::fs::read(path).ok();
        record.reopened = earlier.is_some();
        let opened = match &earlier {
            Some(_) => std::fs::OpenOptions::new().append(true).open(path),
            None => create_private(path),
        };
        match opened {
            Ok(mut file) => {
                if let Some(earlier) = &earlier {
                    let earlier = record_rows(earlier);
                    record.entries = entries(&earlier.rows);
                    record.change = Change::last(&earlier.rows);
                    record.files = Files::replay(&earlier.rows);
                    // End a torn row before appending, without turning it into a committed event.
                    if earlier.cut_short
                        && let Err(why) = file.write_all(b"!\n")
                    {
                        return (record, Some(why.to_string()));
                    }
                }
                record.file = Some(file);
                record.path = Some(path.to_owned());
                let opening = match earlier {
                    Some(_) => json!({ "reopened": now() }),
                    None => json!({ "chat": 1, "cwd": cwd, "started": now() }),
                };
                record.write(&opening);
                (record, None)
            }
            Err(why) => (record, Some(format!("{why}"))),
        }
    }

    /// Adds `entry`, written as `line`.
    pub(super) fn push(&mut self, entry: Entry, line: Value) {
        self.entries.push(entry);
        self.write(&line);
    }

    /// Whether it was to be written, and can be no more.
    pub(super) fn lost(&self) -> bool {
        self.recording && self.file.is_none()
    }

    /// Sending can proceed only once recovery can distinguish this step.
    pub(super) fn checkpoint(&mut self, line: &Value) -> Result<()> {
        if self.recording {
            self.write(line);
            self.file
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("this chat can no longer be recorded"))?
                .sync_all()?;
        }
        Ok(())
    }

    pub(super) fn write(&mut self, line: &Value) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let mut line = line.clone();
        if let Some(fields) = line.as_object_mut() {
            fields.insert("at".to_owned(), json!(now()));
        }
        // In one piece, so that a crash leaves a whole line or its beginning.
        let line = format!("{line}\n");
        if let Err(why) = file.write_all(line.as_bytes()) {
            self.file = None;
            self.unwritten = Some(why.to_string());
        }
    }
}

impl Chat<'_> {
    /// Draws the end of a reopened chat, from its record.
    pub(super) fn redraw(&self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let all = &self.record.entries;
        if all.is_empty() {
            return Ok(());
        }
        let from = all.len().saturating_sub(REDRAWN);
        let asked = all
            .iter()
            .filter(|entry| matches!(entry, Entry::Developer { .. }));
        let messages = changes::some(asked.count(), "message");
        screen.note(&if from == 0 {
            format!("(reopened: {messages} before this, and what came of them follows)")
        } else {
            format!("(reopened: {messages} before this; the last {REDRAWN} things said follow)")
        })?;
        for entry in all.iter().skip(from) {
            match entry {
                Entry::Developer { to, text } => {
                    screen.note(&format!("> {} (to {to})", lines(&cut(text, 300))))?;
                }
                Entry::Agent { by, text, .. } => {
                    screen.note(&format!("[{by}]"))?;
                    screen.told(&lines(&cut(text.trim_end(), 1_000)))?;
                }
                Entry::Told(told) => {
                    screen.note(&format!("({})", cut(&told.line, 1_000)))?;
                }
            }
        }
        screen.note("(the agent has not seen these: they go with your next message, shown first)")
    }
}

/// The turns a record's rows hold, each signed as it was: the person's
/// to the agent they went to, by its name, and each agent's.
fn entries(rows: &[Value]) -> Vec<Entry> {
    let named = |id: &str| {
        rows.iter()
            .find(|line| text(line, "agent") == Some(id))
            .and_then(|line| text(line, "name"))
            .unwrap_or(id)
            .to_owned()
    };
    rows.iter()
        .filter(|line| speaks(line))
        .filter_map(|line| {
            if let Some(told) = text(line, "told") {
                return Some(Entry::Told(Told {
                    line: told.to_owned(),
                    names: read_paths(line.get("names")),
                    unnamed: text(line, "unnamed").unwrap_or(told).to_owned(),
                }));
            }
            let said = text(line, "text")?.to_owned();
            let by = text(line, "by")?;
            if from_person(line) {
                return Some(Entry::Developer {
                    to: named(text(line, "to").unwrap_or("an agent")),
                    text: said,
                });
            }
            let list = |key: &str| {
                line.get(key)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
            };
            let unsaid = list("unsaid").filter_map(|change| {
                let how = How::deserialize(change.get("how")?).ok()?;
                Some((how, read_path(change.get("path")?)?))
            });
            Some(Entry::Agent {
                by: text(line, "signed").map_or_else(|| named(by), str::to_owned),
                text: told(&said, text(line, "stopped").unwrap_or("end_turn")),
                silent: said.trim().is_empty(),
                files: list("files")
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
                unsaid: unsaid.collect(),
            })
        })
        .collect()
}

/// Whether a line of a record is an entry of the chat: something said in
/// it, or told of the files.
pub(super) fn speaks(line: &Value) -> bool {
    text(line, "told").is_some() || text(line, "by").is_some() && text(line, "text").is_some()
}

/// Whether a line of a record is a message of the person's: it says who it
/// went to, which an agent's turn does not, and an agent can have any id.
#[must_use]
pub fn from_person(line: &Value) -> bool {
    text(line, "by") == Some("developer") && line.get("to").is_some()
}

/// A record as its file holds it, for all that read one: the chat reopened,
/// the list of chats, `forget`, and the end of a chat no agent opened.
pub struct Rows {
    /// Each row that ended and reads as JSON, in order. ⚠ A damaged one that
    /// still reads is among them: a chat reopened goes on with what there is.
    pub rows: Vec<Value>,
    /// The first row that ended and is not as one is written, counted from
    /// one: it does not read, or is no object with something in it.
    pub damaged: Option<usize>,
    /// Whether the last row was cut short, as a crash leaves one. ⚠ It lacks
    /// its newline, and is none of the rows however whole it looks.
    pub cut_short: bool,
}

/// What the file of a record `holds`. A row has ended once its newline is
/// written. One that a chat reopened marked with `!`, having found it cut
/// short, is passed over: it is neither a row nor damage.
#[must_use]
pub fn record_rows(holds: &[u8]) -> Rows {
    let mut read = Rows {
        rows: Vec::new(),
        damaged: None,
        cut_short: false,
    };
    for (index, line) in holds.split_inclusive(|&byte| byte == b'\n').enumerate() {
        let Some(row) = line.strip_suffix(b"\n") else {
            read.cut_short = true;
            break;
        };
        if row.ends_with(b"!") {
            continue;
        }
        let whole = serde_json::from_slice::<Value>(row)
            .ok()
            .filter(|row| row.as_object().is_some_and(|fields| !fields.is_empty()));
        if whole.is_none() {
            read.damaged.get_or_insert(index + 1);
        }
        // What is left of a damaged one, with a sign for each byte that is no text.
        let left = || serde_json::from_str(&String::from_utf8_lossy(row)).ok();
        read.rows.extend(whole.or_else(left));
    }
    read
}

/// Before deletion every committed row must be readable. A crash may leave
/// a partial row at EOF or one marked with `!` by a subsequent reopen.
pub(super) fn before_deletion(path: &Path) -> Result<Vec<Value>> {
    let held = std::fs::read(path).context("could not read the chat's record")?;
    let held = record_rows(&held);
    if let Some(row) = held.damaged {
        bail!("row {row} of the chat's record is damaged");
    }
    Ok(held.rows)
}

/// What an agent said in a turn, as a hand-over tells it: with how the turn
/// ended, when it did not end as the agent finishing.
pub(super) fn told(said: &str, stopped: &str) -> String {
    if stopped == "end_turn" {
        return said.to_owned();
    }
    let mut told = said.trim_end().to_owned();
    if !told.is_empty() {
        told.push('\n');
    }
    told.push_str(&format!("(its turn ended: {stopped})"));
    told
}

/// A new file at `path` readable by its owner alone, in a folder only they
/// can open.
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    if let Some(dir) = path.parent() {
        crate::private_dir(dir)?;
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// `row` with `key` set to `value`, when there is one.
pub(super) fn with(mut row: Value, key: &str, value: Option<impl serde::Serialize>) -> Value {
    if let (Some(fields), Some(value)) = (row.as_object_mut(), value) {
        fields.insert(key.to_owned(), json!(value));
    }
    row
}

/// Now, in milliseconds since 1970.
pub(super) fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Now, in seconds since 1970.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_structured_changes_with_a_path_inside_the_chat_are_reopened() {
        let row = json!({"by":"fake","text":"done","files":["reported.txt"],"unsaid":[
            "added old.txt",
            {"how":"changed","path":"two\nlines"},
            {"how":"deleted","path":"removed"},
            {"how":"added","path":"../outside"},
            {"how":"added","path":[256]},
            {"how":"unknown","path":"another"}
        ]});
        let entries = entries(&[row]);
        let [Entry::Agent { files, unsaid, .. }] = entries.as_slice() else {
            panic!("expected the agent's answer");
        };
        assert_eq!(files, &["reported.txt"]);
        assert_eq!(
            unsaid,
            &[
                (How::Changed, PathBuf::from("two\nlines")),
                (How::Deleted, PathBuf::from("removed")),
            ]
        );
    }

    /// A row is one once its newline is written: the last, cut short, is
    /// none however whole it looks, and neither is one marked as cut short.
    #[test]
    fn a_row_has_ended_once_its_newline_is_written() {
        let read = |holds: &str| {
            let read = record_rows(holds.as_bytes());
            (read.rows, read.damaged, read.cut_short)
        };
        let (one, two) = (json!({ "chat": 1 }), json!({ "by": "fake" }));
        let both = || vec![one.clone(), two.clone()];
        assert_eq!(read(""), (vec![], None, false));
        assert_eq!(read(&format!("{one}\n{two}\n")), (both(), None, false));
        // Whole but for its newline, and torn.
        assert_eq!(
            read(&format!("{one}\n{two}")),
            (vec![one.clone()], None, true)
        );
        assert_eq!(
            read(&format!("{one}\n{{\"by")),
            (vec![one.clone()], None, true)
        );
        assert_eq!(read("{\"chat"), (vec![], None, true));
        // Marked by the chat that found it so, with what was written after.
        let marked = format!("{one}\n{two}!\n{two}\n");
        assert_eq!(read(&marked), (both(), None, false));
        assert_eq!(read(&format!("{one}\n{{\"by!\n")), (vec![one], None, false));
    }

    /// A row that ended and is not as one is written is damage, and is
    /// numbered as the file has it: a marked row before it counts. What
    /// still reads of it is kept for the chat that is reopened.
    #[test]
    fn a_damaged_row_is_numbered_and_read_as_far_as_it_can_be() {
        let (one, two) = (json!({ "chat": 1 }), json!({ "by": "fake" }));
        for (bad, left) in [
            ("broken", None),
            ("", None),
            ("{\"by\":", None),
            ("{}", Some(json!({}))),
            ("[1]", Some(json!([1]))),
            ("null", Some(Value::Null)),
        ] {
            let read = record_rows(format!("{one}\n{{\"cut!\n{bad}\n{two}\nbroken\n").as_bytes());
            assert_eq!(read.damaged, Some(3), "{bad:?}");
            let rows: Vec<Value> = [Some(one.clone()), left, Some(two.clone())]
                .into_iter()
                .flatten()
                .collect();
            assert_eq!((read.rows, read.cut_short), (rows, false), "{bad:?}");
        }
        // A byte that is no text damages its row, which reads but for it.
        let read = record_rows(b"{\"text\":\"a\xf0b\"}\n");
        assert_eq!(read.damaged, Some(1));
        assert_eq!(read.rows, [json!({ "text": "a\u{fffd}b" })]);
    }

    /// A record that can no longer be written keeps why until it is told.
    #[test]
    fn a_record_that_cannot_be_written_says_why_once() {
        let (mut record, _) = Record::open(None, Path::new("/"));
        // Opened for reading, this very program refuses the write.
        let unwritable = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        record.file = Some(unwritable);
        record.write(&json!({ "by": "developer" }));
        assert!(record.file.is_none());
        assert!(record.unwritten.take().is_some());
        record.write(&json!({ "by": "developer" }));
        assert!(record.unwritten.is_none());
    }
}
