//! A record this machine keeps beside its chats, for evaluations and
//! memories: a JSON object a line, each naming the folder it is of and its
//! number there. ⚠ It holds what the person asked or said: private to
//! them, and never sent anywhere but where the chat sends it.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::auth::storage::{private_dir, private_file};

/// One such record: the file at `path`, whose lines are numbered by `key`.
pub(crate) struct Ledger {
    path: PathBuf,
    key: &'static str,
}

impl Ledger {
    pub(crate) fn at(path: PathBuf, key: &'static str) -> Self {
        Self { path, key }
    }

    /// Appends `row`, as of the one numbered `number` in the folder `cwd`;
    /// with no number, as the next one there, whose number is returned. ⚠
    /// Under the file's lock: two chats can number and write at once.
    pub(crate) fn add(&self, cwd: &Path, number: Option<usize>, row: Value) -> Result<usize> {
        if let Some(dir) = self.path.parent() {
            private_dir(dir)?;
        }
        let mut file = private_file()
            .read(true)
            .append(true)
            .create(true)
            .open(&self.path)?;
        file.lock()?;
        let mut held = Vec::new();
        file.seek(SeekFrom::Start(0))?;
        file.read_to_end(&mut held)?;
        let here = here(cwd);
        let number = match number {
            Some(number) => number,
            None => {
                let numbers = rows(&held).filter(|row| row.get("cwd") == Some(&here));
                let numbers = numbers.filter_map(|row| row.get(self.key)?.as_u64());
                let last = numbers.max().unwrap_or(0);
                usize::try_from(last)
                    .unwrap_or(usize::MAX)
                    .saturating_add(1)
            }
        };
        let Value::Object(mut fields) = row else {
            bail!("a record of this machine's holds objects");
        };
        fields.insert(self.key.to_owned(), json!(number));
        fields.insert("cwd".to_owned(), here);
        let mut line = Vec::new();
        // A line a crash cut short ends before this one begins.
        if held.last().is_some_and(|last| *last != b'\n') {
            line.push(b'\n');
        }
        serde_json::to_writer(&mut line, &fields)?;
        line.push(b'\n');
        // One write a line: another chat's never lands inside it.
        file.write_all(&line)?;
        file.flush()?;
        Ok(number)
    }

    /// The lines of the folder `cwd`, oldest first, each with its number.
    /// A line that cannot be read, or names no number, is passed over.
    pub(crate) fn rows(&self, cwd: &Path) -> Result<Vec<(usize, Value)>> {
        let mut file = match std::fs::File::open(&self.path) {
            Ok(file) => file,
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(why) => return Err(why.into()),
        };
        file.lock_shared()?;
        let mut read = Vec::new();
        file.read_to_end(&mut read)?;
        let here = here(cwd);
        let numbered = rows(&read).filter(|row| row.get("cwd") == Some(&here));
        Ok(numbered
            .filter_map(|row| Some((super::number_at(&row, self.key)?, row)))
            .collect())
    }
}

/// The folder `cwd` as the record names it.
fn here(cwd: &Path) -> Value {
    json!(cwd.to_string_lossy())
}

/// The objects the lines of `read` hold: a line that is not one is passed
/// over, as one a crash cut short.
fn rows(read: &[u8]) -> impl Iterator<Item = Value> + '_ {
    read.split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .filter(Value::is_object)
}
