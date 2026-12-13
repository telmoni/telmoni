//! A chat's record on this machine: what was said, a line each, read back
//! when the chat is resumed.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::{Value, json};
use tracing::debug;

use super::board::first_line;
use super::handoff::Change;
use super::{Beside, changes, evals, memories, now, number_at, restore};
use crate::output::{clipped, printable};
use crate::storage::{private_dir, private_file};
use crate::text;

/// What ends the name of the folder a chat's snapshots of the files are
/// kept in, beside its record.
pub(crate) const SNAPSHOTS: &str = "files";

/// What ends the name of the folder a chat's runs each have a copy of the
/// repository in, beside its record.
pub(crate) const RUNS: &str = "runs";

// An editor appends its thread number to the timestamp and process ID.
fn valid_chat_id(id: &str) -> bool {
    id.len() <= 40
        && matches!(id.split('-').count(), 2 | 3)
        && id
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Saved evaluations and terminal arguments both supply untrusted IDs.
pub(crate) fn chat_file(dir: &Path, chat: &str) -> Result<PathBuf> {
    anyhow::ensure!(
        valid_chat_id(chat),
        "a chat is named by digits and hyphens, as telmoni resume lists it"
    );
    Ok(dir.join(format!("{chat}.jsonl")))
}

/// A chat as `resume` lists it.
pub(crate) struct Held {
    pub(crate) id: String,
    pub(crate) started: u64,
    pub(crate) turns: usize,
    /// The names of the agents that worked in it, in order.
    pub(crate) agents: Vec<String>,
    /// The person's first message, in a line.
    pub(crate) first: String,
    pub(crate) last_agent: Option<String>,
    pub(crate) cwd: PathBuf,
}

fn opening(row: &Value) -> Option<(u64, &Path)> {
    Some((row.get("started")?.as_u64()?, Path::new(text(row, "cwd")?)))
}

/// A resume hint needs the chat's folder, without reading its whole history.
pub(crate) fn recorded_here(path: &Path, cwd: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut file = BufReader::new(file);
    let mut line = Vec::new();
    while let Ok(1..) = file.read_until(b'\n', &mut line) {
        if let Some(row) = record_lines(&line).first() {
            return opening(row).is_some_and(|(_, folder)| folder == cwd);
        }
        line.clear();
    }
    false
}

/// The chats in `dir` held in `cwd`, newest first.
pub(crate) fn held_here(dir: &Path, cwd: &Path) -> Vec<Held> {
    let mut found: Vec<Held> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| summary(&entry.path()))
        .filter(|held| held.cwd == cwd)
        .collect();
    found.sort_by(|a, b| b.started.cmp(&a.started).then(b.id.cmp(&a.id)));
    found
}

/// What the record at `path` says of its chat; none when it is no record.
pub(crate) fn summary(path: &Path) -> Option<Held> {
    if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") || !path.is_file() {
        return None;
    }
    let id = path
        .file_stem()?
        .to_str()
        .filter(|id| valid_chat_id(id))?
        .to_owned();
    let read = std::fs::read(path).ok()?;
    let lines = record_lines(&read);
    let (started, cwd) = opening(lines.first()?)?;
    let field = |line: &Value, key: &str| text(line, key).map(str::to_owned);
    let mut held = Held {
        id,
        started,
        turns: 0,
        agents: Vec::new(),
        first: String::new(),
        last_agent: None,
        cwd: cwd.to_owned(),
    };
    for line in &lines {
        if held.last_agent.is_none() {
            held.last_agent = field(line, "agent");
        }
        if let Some(name) = field(line, "name")
            && field(line, "agent").is_some()
            && !held.agents.contains(&printable(&name))
        {
            held.agents.push(printable(&name));
        }
        if let Some(active) = field(line, "working") {
            held.last_agent = Some(active);
        }
        match field(line, "by").as_deref() {
            // What a check found was sent for the person, not typed by them.
            Some("developer") if line.get("told").is_some() => {}
            Some("developer") => {
                held.turns += 1;
                if held.first.is_empty() {
                    held.first = clipped(&first_line(text(line, "text").unwrap_or_default()));
                }
            }
            Some(by) if line.get("working").is_none() => held.last_agent = Some(by.to_owned()),
            Some(_) => {}
            None => {}
        }
    }
    Some(held)
}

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
        text: String,
        /// The files it changed, as it said.
        files: Vec<String>,
        /// A reviewer's answer: the question it was asked, how it ended, what it said.
        review: bool,
        /// The review or run it came from, by its number.
        beside: Option<usize>,
    },
    /// Something that happened to the files outside an agent's turn, as
    /// each agent is told it.
    Told(String),
    /// A memory of the folder saved or retired, as each agent whose session
    /// has begun is told it: one yet to begin opens with the memories as
    /// they then stand.
    Memory(String),
}

/// The chat as it happened, for catching agents up and reopening it. ⚠ It
/// holds what the person typed: private to them, and never sent anywhere.
#[derive(Default)]
pub(super) struct Record {
    /// What a record reopened says worked beside the chat, and its
    /// evaluations, until the chat takes them.
    pub(super) beside: Vec<Beside>,
    pub(super) evals: Vec<evals::Eval>,
    /// What a record reopened says its sessions were given of the folder's
    /// memories, until the chat takes it.
    pub(super) given: Vec<memories::Given>,
    /// What a record reopened says of the files, until the chat takes it.
    pub(super) files: changes::Files,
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
            recording: path.is_some(),
            ..Self::default()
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
                    let rows = record_lines(earlier);
                    record.entries = entries(&rows);
                    record.change = Change::last(&rows);
                    record.beside = restore(&rows);
                    record.evals = evals::restore(&rows);
                    record.given = memories::restore(&rows);
                    record.files = changes::Files::replay(&rows);
                    // End a torn row before appending, without turning it into a committed event.
                    if earlier.last().is_some_and(|&last| last != b'\n')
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
                record.write(opening);
                (record, None)
            }
            Err(why) => (record, Some(format!("{why}"))),
        }
    }

    /// Adds `entry`, written as `line`.
    pub(super) fn push(&mut self, entry: Entry, line: Value) {
        self.entries.push(entry);
        self.write(line);
    }

    /// Sending can proceed only once recovery can distinguish this step.
    pub(super) fn checkpoint(&mut self, line: Value) -> Result<()> {
        if self.recording {
            self.write(line);
            self.file
                .as_ref()
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "the handoff journal is unavailable; check the saved chat before continuing"
                    )
                })?
                .sync_all()?;
        }
        Ok(())
    }

    pub(super) fn write(&mut self, mut line: Value) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if let Some(fields) = line.as_object_mut() {
            fields.insert("at".to_owned(), json!(now()));
        }
        let mut bytes = line.to_string().into_bytes();
        bytes.push(b'\n');
        // One write a row: a CLI killed mid-row leaves none half-written.
        if let Err(why) = file.write_all(&bytes).and_then(|()| file.flush()) {
            debug!(%why, "the chat's record could not be written");
            self.file = None;
            self.unwritten = Some(why.to_string());
        }
    }
}

/// `row` with `key` set to `value`, when there is one.
pub(super) fn with(mut row: Value, key: &str, value: Option<&str>) -> Value {
    if let (Some(fields), Some(value)) = (row.as_object_mut(), value) {
        fields.insert(key.to_owned(), json!(value));
    }
    row
}

/// The turns a record's lines hold, each signed as it was: the person's
/// to the agent they went to, by its name, and each agent's.
fn entries(lines: &[Value]) -> Vec<Entry> {
    let named = |id: &str| {
        lines
            .iter()
            .find(|line| text(line, "agent") == Some(id))
            .and_then(|line| text(line, "name"))
            .unwrap_or(id)
            .to_owned()
    };
    lines
        .iter()
        .filter_map(|line| {
            if let Some(told) = text(line, "told") {
                let told = told.to_owned();
                return Some(if memories::told_of(line) {
                    Entry::Memory(told)
                } else {
                    Entry::Told(told)
                });
            }
            let said = text(line, "text")?.to_owned();
            let by = text(line, "by").or_else(|| text(line, "reviewBy"));
            match by.or_else(|| text(line, "runBy"))? {
                "developer" => Some(Entry::Developer {
                    to: named(text(line, "to").unwrap_or("an agent")),
                    text: said,
                }),
                by => Some(Entry::Agent {
                    by: text(line, "signed").map_or_else(|| named(by), str::to_owned),
                    text: told(&said, text(line, "stopped").unwrap_or("end_turn")),
                    files: line
                        .get("files")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                    review: line.get("reviewBy").is_some() || line.get("runBy").is_some(),
                    beside: ["reviewRun", "run"]
                        .into_iter()
                        .find_map(|key| number_at(line, key)),
                }),
            }
        })
        .collect()
}

/// A crash can leave valid JSON without the newline that commits it.
fn record_lines(record: &[u8]) -> Vec<Value> {
    let end = record.iter().rposition(|&b| b == b'\n').unwrap_or(0);
    String::from_utf8_lossy(record.get(..end).unwrap_or_default())
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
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
    if let Some(dir) = path.parent() {
        private_dir(dir)?;
    }
    private_file().write(true).create_new(true).open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only two or three runs of ASCII digits, within 40 bytes, name a chat's file.
    #[test]
    fn only_terminal_and_editor_ids_can_name_chat_files() {
        let dir = Path::new("chats");
        for id in ["1-2", "3-4-5", &format!("{}-1", "9".repeat(38))] {
            assert_eq!(chat_file(dir, id).unwrap(), dir.join(format!("{id}.jsonl")));
        }
        for id in [
            "",
            "one",
            "1",
            "1--2",
            "-1-2",
            "1-2-",
            "1-2-3-4",
            "1-２",
            "1-\n2",
            "../1-2",
            "/1-2",
            "1-2\\3",
            &format!("{}-1", "9".repeat(39)),
        ] {
            assert!(chat_file(dir, id).is_err(), "{id:?}");
        }
    }

    /// A record that can no longer be written keeps why until it is told.
    #[test]
    fn a_record_that_cannot_be_written_says_why_once() {
        let (mut record, _) = Record::open(None, Path::new("/"));
        // Opened for reading, this very program refuses the write.
        let unwritable = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        record.file = Some(unwritable);
        record.write(json!({ "by": "developer" }));
        assert!(record.file.is_none());
        assert!(record.unwritten.take().is_some());
        record.write(json!({ "by": "developer" }));
        assert!(record.unwritten.is_none());
    }
}
