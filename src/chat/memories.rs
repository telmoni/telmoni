//! Memories: facts the person saves for a folder with `/remember`, kept on
//! this machine, and given to each agent that starts a session there in one
//! block at the opening of its first message. ⚠ A memory goes to every
//! agent: nothing that looks like a secret is saved.

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::{Value, json};

use super::evals::numbers;
use super::ledger::Ledger;
use super::{Chat, Entry, Screen, changes, now};
use crate::acp::text;
use crate::transport::{one_line, printable, printable_error};

/// The most characters a memory holds: one fact, read in a breath.
const LONGEST: usize = 500;

/// The most characters of memories a block holds: it is sent at the start
/// of every session, so it is kept small.
const BLOCK: usize = 2_000;

/// The record of this machine's memories, beside its chats: a JSON object
/// a line, each naming the memory it is of and the folder it is for.
pub struct Memories {
    ledger: Ledger,
}

/// One memory as its folder's record holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Memory {
    /// Its number among the folder's memories.
    pub number: usize,
    pub fact: String,
    /// Whether it was retired, and is given to no agent since.
    pub retired: bool,
}

impl Memories {
    /// The record kept at `path`.
    pub fn at(path: PathBuf) -> Self {
        Self {
            ledger: Ledger::at(path, "memory"),
        }
    }

    /// Saves `fact` for the folder `cwd`, as the person said it in the chat
    /// `chat`, where it is recorded: its number.
    fn add(&self, cwd: &Path, fact: &str, chat: Option<&str>) -> Result<usize> {
        let row = json!({ "at": now(), "fact": fact, "by": "developer", "chat": chat });
        self.ledger.add(cwd, None, row)
    }

    /// Retires the memory `number` of the folder `cwd`.
    fn retire(&self, cwd: &Path, number: usize) -> Result<()> {
        let row = json!({ "at": now(), "retired": true });
        self.ledger.add(cwd, Some(number), row).map(|_| ())
    }

    /// The memories of the folder `cwd`, oldest first. A line that cannot
    /// be read is passed over.
    pub fn held(&self, cwd: &Path) -> Result<Vec<Memory>> {
        let mut held: Vec<Memory> = Vec::new();
        for (number, row) in self.ledger.rows(cwd)? {
            match held.iter_mut().find(|one| one.number == number) {
                Some(one) => one.retired |= row.get("retired") == Some(&Value::Bool(true)),
                None => {
                    if let Some(fact) = text(&row, "fact") {
                        held.push(Memory {
                            number,
                            fact: fact.to_owned(),
                            retired: false,
                        });
                    }
                }
            }
        }
        Ok(held)
    }
}

/// The memories a session opens with, and their numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) text: String,
    pub(crate) given: Vec<usize>,
}

impl Block {
    /// The text `then`, opened by `block` where there is one.
    pub(crate) fn before(block: Option<&Self>, then: String) -> String {
        match block {
            Some(block) => format!("{}\n\n{then}", block.text),
            None => then,
        }
    }
}

/// The block a session opens with, of the memories `held` for its folder:
/// those not retired, newest first, as many as fit; none where none is.
pub(crate) fn block(held: &[Memory]) -> Option<Block> {
    let active: Vec<&Memory> = held.iter().rev().filter(|one| !one.retired).collect();
    let mut lines = Vec::new();
    let mut given = Vec::new();
    let mut room = BLOCK;
    for memory in &active {
        let line = format!("#{}: {}", memory.number, memory.fact);
        let size = line.chars().count();
        if size > room {
            break;
        }
        room -= size;
        lines.push(line);
        given.push(memory.number);
    }
    if lines.is_empty() {
        return None;
    }
    let mut text = format!(
        "Memories the developer saved for this folder with Telmoni, newest first. Each holds \
         for every agent working here:\n{}",
        lines.join("\n")
    );
    let left = active.len() - given.len();
    if left > 0 {
        text.push_str(&format!(
            "\n({left} older {} left out for size.)",
            if left == 1 { "one was" } else { "ones were" }
        ));
    }
    Some(Block { text, given })
}

/// What a session's first message opens with, of the folder's memories.
pub(crate) enum Opening {
    /// As shown for a yes: kept, whatever has been saved since.
    Shown(Option<Block>),
    /// Not shown: what the folder holds as the message goes, which is said.
    Unshown,
}

/// Shows `block`, which a session by `who` would open with, where there is
/// one.
fn show_opening(screen: &mut Screen<'_, '_>, who: &str, block: Option<&Block>) -> Result<()> {
    match block {
        Some(block) => screen.shown(
            &format!("{who} would first be given the memories saved for this folder:"),
            &block.text,
        ),
        None => Ok(()),
    }
}

/// What a chat's sessions were given, as its record says: to whom, and
/// which memories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Given {
    pub(crate) to: String,
    pub(crate) given: Vec<usize>,
}

/// The row a chat's record keeps of `block` given to `to`.
fn given_row(to: &str, block: &Block) -> Value {
    json!({ "given": to, "memories": block.given, "text": block.text })
}

/// What the record's `rows` say each session was given.
pub(crate) fn restore(rows: &[Value]) -> Vec<Given> {
    rows.iter()
        .filter_map(|row| {
            let to = text(row, "given")?;
            let numbers = row.get("memories")?.as_array()?;
            let given = numbers
                .iter()
                .filter_map(Value::as_u64)
                .filter_map(|number| usize::try_from(number).ok())
                .collect();
            Some(Given {
                to: printable(to),
                given,
            })
        })
        .collect()
}

/// Whether a row of a chat's record tells of a memory saved or retired.
pub(crate) fn told_of(row: &Value) -> bool {
    row.get("remembered").is_some() || row.get("retired").is_some()
}

/// Why `fact` looks as if it holds a secret, where it does: it would go to
/// every agent.
pub(crate) fn secret_like(fact: &str) -> Option<&'static str> {
    if crate::transport::has_token(fact) {
        return Some("a Telmoni token");
    }
    if fact.contains("-----BEGIN") {
        return Some("a private key");
    }
    let words = fact.split(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '<' | '>')
    });
    for word in words {
        let word = word.trim_end_matches(['.', ':', '!', '?']);
        let begins = |prefix: &&str| {
            word.strip_prefix(*prefix)
                .is_some_and(|rest| rest.len() >= 12)
        };
        if KEYS.iter().any(begins) {
            return Some("an API key or a token, by how it begins");
        }
        if word.starts_with("eyJ") && word.matches('.').count() == 2 && word.len() >= 30 {
            return Some("a signed token");
        }
        // The word whole, and what it sets: a key's padding ends in `=`.
        let set = word.split_once(['=', ':']).map(|(_, value)| value);
        if [Some(word), set].into_iter().flatten().any(random) {
            return Some("a long run of letters and digits, as keys and tokens are");
        }
    }
    let lower = fact.to_lowercase();
    for name in NAMES {
        let mut from = 0;
        while let Some(at) = lower.get(from..).and_then(|rest| rest.find(name)) {
            let after = from + at + name.len();
            let rest = lower.get(after..).unwrap_or_default();
            let rest = rest.trim_start_matches([' ', '"', '\'']);
            let set = rest.strip_prefix('=').map(|value| (value, true));
            if let Some((value, assigned)) =
                set.or(rest.strip_prefix(':').map(|value| (value, false)))
            {
                let value = value.trim_start_matches([' ', '"', '\'']);
                let value = value.split_whitespace().next().unwrap_or_default();
                let value = value.trim_end_matches(['.', ',', ';', '!', '?', ')']);
                // `${TOKEN}`, `<password>` and `****` stand for one: none is set.
                let standing = value.starts_with(['$', '<', '{', '[', '%', '*']);
                // After a colon, a word of letters alone is the prose going on.
                let worded = !assigned && value.chars().all(char::is_alphabetic);
                if value.len() >= 6 && !standing && !worded {
                    return Some("a password or a key set to a value");
                }
            }
            from = after;
        }
    }
    None
}

/// Whether `word` reads as random, as keys and tokens do: 32 characters or
/// more of hexadecimal digits, or of those keys are written in with digits
/// and letters of both cases. A path or a name is mostly in one case.
fn random(word: &str) -> bool {
    let has = |what: fn(&char) -> bool| word.chars().any(|c| what(&c));
    let hex = word.split(|c: char| !c.is_ascii_hexdigit()).any(|run| {
        run.len() >= 32
            && run.chars().any(|c| c.is_ascii_alphabetic())
            && run.chars().any(|c| c.is_ascii_digit())
    });
    let keyed = word.chars().count() >= 32
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '/' | '='))
        && has(char::is_ascii_digit)
        && has(char::is_ascii_lowercase)
        && has(char::is_ascii_uppercase);
    hex || keyed
}

/// How the keys and tokens of well-known services begin.
const KEYS: &[&str] = &[
    "sk-",
    "sk_live_",
    "sk_test_",
    "rk_live_",
    "pk_live_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxa-",
    "xoxb-",
    "xoxp-",
    "xoxr-",
    "xoxs-",
    "AKIA",
    "ASIA",
    "AIza",
    "ya29.",
    "hf_",
    "npm_",
    "pypi-",
];

/// Names a secret is set under.
const NAMES: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "api-key",
    "apikey",
    "access_key",
    "private_key",
    "client_secret",
];

/// What is said where this folder's memories cannot be read.
const UNREAD: &str = "this folder's memories could not be read, so none is given";

/// The block a session in `cwd` opens with, from the memories kept at `path`
/// when there are any: the error is the line saying why none is given.
pub(crate) fn opening_at(
    path: Option<&Path>,
    cwd: &Path,
) -> std::result::Result<Option<Block>, String> {
    let Some(path) = path else {
        return Ok(None);
    };
    Memories::at(path.to_owned())
        .held(cwd)
        .map(|held| block(&held))
        .map_err(|why| format!("({UNREAD}: {})", printable_error(&why)))
}

impl Chat<'_> {
    /// The block a session starting now opens with, where this folder has
    /// memories to give. What cannot be read is said, and none is given.
    pub(super) fn opening(&self, screen: &mut Screen<'_, '_>) -> Result<Option<Block>> {
        match opening_at(self.place.memories.as_deref(), self.place.cwd) {
            Ok(opening) => Ok(opening),
            Err(unread) => {
                screen.note(&unread)?;
                Ok(None)
            }
        }
    }

    /// [`Self::opening`], shown first as what `who` would be given.
    pub(super) fn opening_shown(
        &self,
        screen: &mut Screen<'_, '_>,
        who: &str,
    ) -> Result<Option<Block>> {
        let block = self.opening(screen)?;
        show_opening(screen, who, block.as_ref())?;
        Ok(block)
    }

    /// Says `line`, a memory saved or retired, and keeps it as `row`: each
    /// agent whose session has begun is told it with its next message, and
    /// one yet to begin opens with the memories as they then stand.
    fn tell_memory(&mut self, screen: &mut Screen<'_, '_>, line: String, row: Value) -> Result<()> {
        screen.note(&format!("({line})"))?;
        let row = changes::with(row, "told", Some(&line));
        self.record.push(Entry::Memory(line), row);
        Ok(())
    }

    /// Keeps that the session of `to` opened with `block`, for `/memory`
    /// and for the chat reopened.
    pub(super) fn gave(&mut self, to: &str, block: &Block) {
        self.record.write(given_row(to, block));
        self.given.push(Given {
            to: to.to_owned(),
            given: block.given.clone(),
        });
    }

    /// Takes what follows `/remember`: a fact saved for this folder, which
    /// each agent here is told and each session here opens with.
    pub(super) fn remember(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        // One line: the block gives each memory one.
        let fact = one_line(rest);
        if fact.is_empty() {
            return screen.aside(
                "Usage: /remember <fact>: saved for this folder, and given to each agent that \
                 works here",
            );
        }
        let Some(path) = self.place.memories.clone() else {
            return screen.aside(NO_RECORD);
        };
        let long = fact.chars().count();
        if long > LONGEST {
            return screen.aside(&format!(
                "(not remembered: a memory holds at most {LONGEST} characters, and this has \
                 {long})"
            ));
        }
        if let Some(why) = secret_like(&fact) {
            return screen.aside(&format!(
                "(not remembered: it looks as if it holds {why}, and a memory goes to every \
                 agent here)"
            ));
        }
        let chat = self.place.record.as_deref().and_then(Path::file_stem);
        let chat = chat.map(|chat| chat.to_string_lossy().into_owned());
        let number = match Memories::at(path).add(self.place.cwd, &fact, chat.as_deref()) {
            Ok(number) => number,
            Err(why) => {
                return screen.aside(&format!(
                    "(not remembered: the record of memories could not be written: {})",
                    printable_error(&why)
                ));
            }
        };
        self.tell_memory(
            screen,
            format!("The developer saved memory #{number} for this folder: {fact}"),
            json!({ "remembered": number }),
        )?;
        screen.aside(
            "(each agent here is told it with its next message, and each session that starts \
             here opens with it)",
        )
    }

    /// Takes what follows `/memory`: nothing, for this folder's memories and
    /// what this chat's sessions were given; or `retire <number>`.
    pub(super) fn memory(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        let Some(path) = self.place.memories.clone() else {
            return screen.aside(NO_RECORD);
        };
        let retiring = match rest.split_once(char::is_whitespace) {
            Some(("retire", number)) => Some(number.trim().trim_start_matches('#')),
            None if rest.is_empty() => None,
            _ => return screen.aside(USAGE),
        };
        let held = match Memories::at(path.clone()).held(self.place.cwd) {
            Ok(held) => held,
            Err(why) => {
                return screen.aside(&format!(
                    "(this folder's memories could not be read: {})",
                    printable_error(&why)
                ));
            }
        };
        match retiring {
            Some(number) => {
                let Ok(number) = number.parse::<usize>() else {
                    return screen.aside(USAGE);
                };
                self.retire(screen, &path, &held, number)
            }
            None => self.list_memories(screen, &held),
        }
    }

    /// Lists the memories `held` for this folder, and what each session of
    /// the chat was given.
    fn list_memories(&self, screen: &mut Screen<'_, '_>, held: &[Memory]) -> Result<()> {
        let active: Vec<&Memory> = held.iter().rev().filter(|one| !one.retired).collect();
        if active.is_empty() {
            screen.aside(
                "No memories saved for this folder: /remember <fact> saves one, and each \
                 session that starts here opens with it",
            )?;
        } else {
            screen.aside("Memories saved for this folder, newest first:")?;
            for memory in &active {
                screen.aside(&format!(
                    "  #{}  {}",
                    memory.number,
                    printable(&memory.fact)
                ))?;
            }
        }
        let retired: Vec<usize> = held
            .iter()
            .filter(|one| one.retired)
            .map(|one| one.number)
            .collect();
        if !retired.is_empty() {
            screen.aside(&format!("Retired: {}", numbers(&retired)))?;
        }
        if !self.given.is_empty() {
            screen.aside("Given in this chat, as each session opened:")?;
            for given in &self.given {
                screen.aside(&format!("  {}: {}", given.to, numbers(&given.given)))?;
            }
        } else if !held.is_empty() {
            screen.aside("Given in this chat: none yet")?;
        }
        if held.is_empty() {
            return Ok(());
        }
        screen.aside("(/remember <fact> saves one; /memory retire <number> stops it being given)")
    }

    /// Retires the memory `number` of those `held` for this folder, and
    /// tells each agent here.
    fn retire(
        &mut self,
        screen: &mut Screen<'_, '_>,
        path: &Path,
        held: &[Memory],
        number: usize,
    ) -> Result<()> {
        let Some(memory) = held.iter().find(|one| one.number == number) else {
            return screen.aside(&format!(
                "(this folder holds no memory #{number}: /memory lists them)"
            ));
        };
        if memory.retired {
            return screen.aside(&format!("(memory #{number} was retired already)"));
        }
        if let Err(why) = Memories::at(path.to_owned()).retire(self.place.cwd, number) {
            return screen.aside(&format!(
                "(memory #{number} was not retired: its record could not be written: {})",
                printable_error(&why)
            ));
        }
        self.tell_memory(
            screen,
            format!(
                "The developer retired memory #{number}, which no longer holds: {}",
                printable(&memory.fact)
            ),
            json!({ "retired": number }),
        )?;
        screen.aside(
            "(each agent here is told with its next message, and no session that starts here \
             is given it)",
        )
    }
}

/// How `/memory` is used.
const USAGE: &str = "Usage: /memory shows this folder's memories and what this chat's sessions \
    were given; /memory retire <number> stops one being given";

/// What memories are told without the CLI's configuration directory.
const NO_RECORD: &str = "(memories need the CLI's configuration directory, where they are kept)";

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    /// Two folders' memories are numbered apart, a retired one stays so, a
    /// line cut short is passed over, and the file is the person's alone.
    #[test]
    fn memories_are_numbered_by_folder_and_retired_by_number() {
        let dir = std::env::temp_dir().join(format!("telmoni-memories-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("kept").join("memories.jsonl");
        let record = Memories::at(path.clone());
        let (one, two) = (Path::new("/work/one"), Path::new("/work/two"));
        assert_eq!(record.held(one).unwrap(), []);
        assert_eq!(
            record
                .add(one, "tests run with make check", Some("c1"))
                .unwrap(),
            1
        );
        assert_eq!(record.add(two, "the API is versioned", None).unwrap(), 1);
        assert_eq!(
            record.add(one, "never edit vendor/", Some("c2")).unwrap(),
            2
        );
        record.retire(one, 1).unwrap();
        // A crash in the middle of a line, and a line that is not an object.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(b"[1]\n{\"memory\": 3, \"cwd\": \"/work/one\", \"fa")
            .unwrap();
        assert_eq!(record.add(one, "the third", None).unwrap(), 3);
        record.retire(one, 1).unwrap();
        let memory = |number, fact: &str, retired| Memory {
            number,
            fact: fact.to_owned(),
            retired,
        };
        assert_eq!(
            record.held(one).unwrap(),
            [
                memory(1, "tests run with make check", true),
                memory(2, "never edit vendor/", false),
                memory(3, "the third", false),
            ]
        );
        assert_eq!(
            record.held(two).unwrap(),
            [memory(1, "the API is versioned", false)]
        );
        let written = std::fs::read_to_string(&path).unwrap();
        let first: Value = serde_json::from_str(written.lines().next().unwrap()).unwrap();
        assert_eq!(first["by"], "developer");
        assert_eq!(first["chat"], "c1");
        assert_eq!(first["cwd"], "/work/one");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(&dir.join("kept")), 0o700);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A block gives the memories not retired, newest first, as many as
    /// fit, and says how many older ones it left out.
    #[test]
    fn a_block_gives_the_newest_memories_that_fit() {
        let memory = |number, fact: String, retired| Memory {
            number,
            fact,
            retired,
        };
        assert_eq!(block(&[]), None);
        assert_eq!(block(&[memory(1, "gone".to_owned(), true)]), None);
        let held = [
            memory(1, "first".to_owned(), false),
            memory(2, "second".to_owned(), true),
            memory(3, "third".to_owned(), false),
        ];
        assert_eq!(
            block(&held),
            Some(Block {
                text: "Memories the developer saved for this folder with Telmoni, newest first. \
                       Each holds for every agent working here:\n#3: third\n#1: first"
                    .to_owned(),
                given: vec![3, 1],
            })
        );
        // Three memories as long as one may be fit in a block; a fourth does not.
        let long = |number| memory(number, "x".repeat(LONGEST), false);
        let four = block(&[long(1), long(2), long(3), long(4)]).unwrap();
        assert_eq!(four.given, [4, 3, 2]);
        assert!(
            four.text
                .ends_with("\n(1 older one was left out for size.)"),
            "{}",
            four.text
        );
        let five = block(&[long(1), long(2), long(3), long(4), long(5)]).unwrap();
        assert_eq!(five.given, [5, 4, 3]);
        assert!(
            five.text
                .ends_with("\n(2 older ones were left out for size.)"),
            "{}",
            five.text
        );
        // Older ones are left out, not packed in where they would fit.
        let short = memory(1, "short".to_owned(), false);
        let packed = block(&[short, long(2), long(3), long(4), long(5)]).unwrap();
        assert_eq!(packed.given, [5, 4, 3]);
        let three = block(&[long(1), long(2), long(3)]).unwrap();
        assert!(!three.text.contains("left out"), "{}", three.text);
        assert_eq!(Block::before(None, "task".to_owned()), "task");
        let opened = Block::before(Some(&three), "task".to_owned());
        assert_eq!(opened, format!("{}\n\ntask", three.text));
    }

    /// A chat reopened knows which of its record's told rows are of
    /// memories, which a session yet to begin is not told.
    #[test]
    fn the_rows_that_tell_of_memories_are_known_again() {
        assert!(told_of(&json!({ "remembered": 1, "told": "saved" })));
        assert!(told_of(&json!({ "retired": 1, "told": "retired" })));
        assert!(!told_of(&json!({ "told": "changed", "snapshot": "s" })));
        assert!(!told_of(&json!({ "given": "Fake", "memories": [1] })));
    }

    /// What a chat's record says each session was given is read back,
    /// printable; rows of anything else are passed over.
    #[test]
    fn what_each_session_was_given_is_read_back() {
        let given = Block {
            text: "the block".to_owned(),
            given: vec![3, 1],
        };
        let rows = [
            json!({ "role": "user", "text": "hello" }),
            given_row("Fake", &given),
            json!({ "given": "x\u{1b}[2Jy", "memories": [1, "2", -1] }),
            json!({ "given": 5, "memories": [1] }),
            json!({ "given": "no numbers" }),
        ];
        assert_eq!(
            restore(&rows),
            [
                Given {
                    to: "Fake".to_owned(),
                    given: vec![3, 1],
                },
                Given {
                    to: "x[2Jy".to_owned(),
                    given: vec![1],
                },
            ]
        );
        assert_eq!(rows[1]["text"], "the block");
    }

    /// What reads as a key, a token or a password is refused, each said
    /// why; what a fact about a project holds is not.
    #[test]
    fn what_looks_like_a_secret_is_named_and_a_projects_facts_are_not() {
        let refused = [
            ("-----BEGIN OPENSSH PRIVATE KEY-----", "a private key"),
            (
                "deploy with sk-ant-api03-abcdefghijklmnop",
                "an API key or a token, by how it begins",
            ),
            (
                "the CI token is (ghp_abcdefghijklmnopqrstuvwxyz0123456789).",
                "an API key or a token, by how it begins",
            ),
            (
                "auth is eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl",
                "a signed token",
            ),
            (
                "AWS wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY is the secret",
                "a long run of letters and digits, as keys and tokens are",
            ),
            (
                "seed=dGhpcyBpcyBhIHNlY3JldCBrZXkgdGhhdCBpcyBsb25n==",
                "a long run of letters and digits, as keys and tokens are",
            ),
            (
                "app.seed=dGhpcyBpcyBhIHNlY3JldCBrZXkgdGhhdCBpcyBsb25n==",
                "a long run of letters and digits, as keys and tokens are",
            ),
            (
                "the session key is fixture_0123456789abcdef0123456789abcdef",
                "a long run of letters and digits, as keys and tokens are",
            ),
            // An old GitHub token was forty hexadecimal digits, as a commit's
            // name is: a commit is named by its first few.
            (
                "the release is 3f2a9c7e1b4d6f8a0c2e4b6d8f0a1c3e5b7d9f2a",
                "a long run of letters and digits, as keys and tokens are",
            ),
            (
                "the DB Password: hunter22",
                "a password or a key set to a value",
            ),
            ("api_key = abcdefgh", "a password or a key set to a value"),
            (
                "set TOKEN=\"abcdefg\" first",
                "a password or a key set to a value",
            ),
        ];
        for (fact, why) in refused {
            assert_eq!(secret_like(fact), Some(why), "{fact}");
        }
        for prefix in KEYS {
            let fact = format!("it uses {prefix}abcdefghijkl");
            let why = Some("an API key or a token, by how it begins");
            assert_eq!(secret_like(&fact), why, "{fact}");
            let short = format!("it uses {prefix}abcdefghijk");
            assert_eq!(secret_like(&short), None, "{short}");
        }
        let kept = [
            "Run cargo xtask ci before reporting done",
            "Migrations live in crates/billing/migrations/0001_create_accounts",
            "the password: none",
            "The config reads api_key: ${API_KEY} from the environment",
            "log in with password: <your password>",
            "the old password: ******** is gone",
            "The tokenizer: sentencepiece",
            "Rows are named like 123e4567-e89b-12d3-a456-426614174000",
            "handleUserAuthenticationCallback is the entry point",
            "Docs at https://example.com/some/long/path/to/a/page?id=12345",
            "Never commit a secret: tokens live in the vault",
            "Commit 3f2a9c7 is the last good build",
        ];
        for fact in kept {
            assert_eq!(secret_like(fact), None, "{fact}");
        }
    }
}
