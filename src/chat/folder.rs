//! A folder is worked in by one agent of one chat at a time. A chat holds it
//! from before it looks at the files for a message until that turn is over and
//! nothing goes on beside it, and while files are put back; what only reads
//! there shares it. Of those that wait for it the first to ask goes first. ⚠ It
//! is a lock on the folder itself, which the system takes off as this program
//! ends, however it does. Only Telmoni heeds it.
//!
//! ⚠ What an agent begins by itself, no message sent, waits for nobody: the
//! chat takes the folder for it once nobody has it and nobody has asked for it.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::copies::{plain, write};
use super::output::Output;
use super::questions::Leaving;
use super::record::now;
use super::seats::Seat;
use super::usage::ago;
use super::{Chat, Event, INPUT_LOST};
use crate::keeper::runs;
use crate::text::printable;

/// How often a folder that is held is asked for again.
pub(super) const LOOK: Duration = Duration::from_millis(200);

/// How long the agents of a chat that died are waited for: what stays beside
/// each ends it, and gives it this long at most.
const DYING: Duration = Duration::from_secs(10);

/// How long one that asked for a folder before is given to take it, once nobody
/// has it: it may have died, or sleep, or wait for more than that folder.
const TURN: Duration = Duration::from_secs(1);

/// What a chat says while it holds a folder, or waits for one, for the others
/// to show and to heed.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Word {
    chat: String,
    folder: PathBuf,
    since: u64,
    /// The agent at work, by its name: none where files are put back.
    #[serde(default)]
    agent: Option<String>,
    /// That agent's id, for this chat alone: none in another's word.
    #[serde(skip)]
    id: Option<String>,
    /// Whether that is work beside its turns.
    #[serde(default)]
    beside: bool,
    /// Whether the agent is in its provider review mode.
    #[serde(default)]
    reads: bool,
    /// The processes of the chat's agents.
    #[serde(default)]
    processes: Vec<u32>,
    /// When it asked for the folder, where it still waits for it: what comes
    /// first of two is what was asked first.
    #[serde(default)]
    waits: Option<String>,
}

impl Word {
    /// What goes on, for one who waits in `folder` since then, at `now`.
    fn told(&self, folder: &Path, now: u64) -> String {
        let agent = self.agent.as_deref().map(printable);
        let goes = match agent {
            Some(agent) if self.reads => format!("{agent} reviews"),
            Some(agent) if self.beside => format!("{agent} has work going on beside its turns"),
            Some(agent) => format!("{agent} is at work"),
            None => "files are being put back".to_owned(),
        };
        let at = if self.folder == folder {
            "in this folder".to_owned()
        } else {
            format!("in {}", printable(&self.folder.to_string_lossy()))
        };
        let since = ago(now.saturating_sub(self.since));
        let chat = printable(&self.chat);
        format!("{goes} {at}, in chat {chat}, begun {since}")
    }
}

/// What waits for a folder, and what is said once nobody waits for it.
pub(super) struct Wait(&'static str, &'static str);

impl Wait {
    /// What waits, and that it does.
    pub(super) fn waits(&self) -> &'static str {
        self.0
    }
}

pub(super) const MESSAGE: Wait = Wait("your message waits", "it was not sent");
pub(super) const BACK: Wait = Wait("putting files back waits", "nothing was put back");
pub(super) const OPENING: Wait = Wait("reopening this chat waits", "it was not reopened");

/// What came of asking for a folder.
enum Took {
    /// It is held now: what chats that died holding it had said.
    Held(Vec<Word>),
    /// Another holds it, or one around it or in it: what that says.
    Taken(Option<Word>),
    /// Nobody does, and another that asked before goes first.
    Later,
    /// It cannot be held, for this.
    Unable(String),
}

struct Held {
    locks: Locks,
    word: Word,
}

/// The locks of a folder and of the ones around it, off once this is dropped.
/// ⚠ Closing a file is not enough for that: a program started meanwhile by
/// another thread has it too until it runs.
pub(super) struct Locks(Vec<File>);

impl Drop for Locks {
    fn drop(&mut self) {
        for file in &self.0 {
            let _ = file.unlock();
        }
    }
}

/// The folder a chat is in, and whether it holds that.
pub(super) struct Folder {
    /// Where each chat's word is kept: none where this one holds nothing.
    words: Option<PathBuf>,
    /// The folder, by its one path.
    path: PathBuf,
    chat: String,
    held: Option<Held>,
    /// Whether its word says that it waits.
    waits: bool,
    /// The chat it lets go first, and since when that one could.
    way: Option<(String, Instant)>,
    /// Whether it was said that it cannot be held.
    said: bool,
    /// Whether an agent told of work beside its turns that no message was
    /// sent for: the folder is asked for at each look while that goes on.
    wanted: bool,
}

impl Folder {
    pub(super) fn new(words: Option<PathBuf>, path: &Path, chat: &str) -> Self {
        Self {
            words: words.filter(|_| plain(chat)),
            path: path.canonicalize().unwrap_or_else(|_| path.to_owned()),
            chat: chat.to_owned(),
            held: None,
            waits: false,
            way: None,
            said: false,
            wanted: false,
        }
    }

    /// Asks for the folder, once, for what `word` says, first `asked` for then.
    fn take(&mut self, word: Word, asked: &str) -> Took {
        let Some(words) = self.words.clone() else {
            return Took::Held(Vec::new());
        };
        if let Some(held) = self.held.take_if(|held| held.word.reads == word.reads) {
            self.says(held.locks, word);
            return Took::Held(Vec::new());
        }
        // Drop our old notice with the lock when switching roles. Otherwise
        // our own live agent looks like a writer left behind by a crashed chat.
        if self.held.is_some() {
            self.let_go();
        }
        let locks = match locked(&self.path, word.reads) {
            Ok(Some(locks)) => locks,
            Ok(None) => {
                self.way = None;
                self.asks(word, asked);
                let mut there = words_in(&words);
                there.retain(|(_, other)| {
                    other.waits.is_none() && other.chat != self.chat && self.meets(other)
                });
                there.sort_by_key(|(_, other)| (!other.reads, other.since));
                return Took::Taken(there.pop().map(|(_, other)| other));
            }
            Err(why) => return Took::Unable(why.to_string()),
        };
        let (mut wait, there): (Vec<_>, Vec<_>) = words_in(&words)
            .into_iter()
            .partition(|(_, other)| other.waits.is_some());
        wait.retain(|(_, other)| {
            let first = other.waits.as_deref() < Some(asked) && other.chat != self.chat;
            first && self.meets(other) && !(other.reads && word.reads)
        });
        wait.sort_by(|(_, a), (_, b)| a.waits.cmp(&b.waits));
        for (path, first) in wait {
            if self.gives_way(&first.chat) {
                drop(locks);
                self.asks(word, asked);
                return Took::Later;
            }
            // Where it still waits it says so again.
            let _ = std::fs::remove_file(path);
        }
        let mut left = Vec::new();
        for (path, other) in there {
            // ⚠ A chat that lives holds the locks its word is about: of one
            // that these locks keep out, the word is of a chat that died.
            let around = self.path.starts_with(&other.folder);
            let inside = other.folder.starts_with(&self.path);
            let died = around && !other.reads || inside && !word.reads;
            if died || other.chat == self.chat {
                let _ = std::fs::remove_file(path);
                // One that only read has left nothing half done.
                left.extend((!other.reads).then_some(other));
            }
        }
        self.says(locks, word);
        Took::Held(left)
    }

    /// Takes it for what `word` says began with no message, where nobody has
    /// it and nobody has said a word of it. ⚠ It waits for nobody and takes
    /// nobody's place: a word that is there is of a chat that asked before, or
    /// of one that died, which whoever sends a message is told of.
    fn takes_free(&mut self, word: Word) {
        let Some(words) = self.words.clone() else {
            return;
        };
        let Ok(Some(locks)) = locked(&self.path, word.reads) else {
            return;
        };
        if !words_in(&words).iter().any(|(_, other)| self.meets(other)) {
            self.says(locks, word);
        }
    }

    /// Holds it by `locks`, and says so by `word`.
    fn says(&mut self, locks: Locks, word: Word) {
        self.puts(&word);
        (self.waits, self.way) = (false, None);
        self.held = Some(Held { locks, word });
    }

    /// Says that it waits for what `word` does, `asked` for then.
    fn asks(&mut self, word: Word, asked: &str) {
        // One that would not wait for it any longer has taken it away.
        let there = self.word().is_some_and(|path| path.exists());
        if !std::mem::replace(&mut self.waits, true) || !there {
            self.puts(&Word {
                waits: Some(asked.to_owned()),
                ..word
            });
        }
    }

    /// Whether `chat`, which asked for the folder before, still has the time it
    /// is given to take it.
    fn gives_way(&mut self, chat: &str) -> bool {
        let way = self.way.take_if(|(first, _)| first == chat);
        let since = way.map_or_else(Instant::now, |(_, since)| since);
        self.way = Some((chat.to_owned(), since));
        since.elapsed() < TURN
    }

    /// Writes `word` where the other chats look. ⚠ Without it they wait all the
    /// same, and are not told for whom.
    fn puts(&self, word: &Word) {
        if let Some(words) = &self.words
            && plain(&word.chat)
            && let Ok(text) = serde_json::to_string(word)
        {
            let _ = write(&words.join(format!("{}.json", word.chat)), &text);
        }
    }

    /// Lets go of it for whoever is to work in it next, for whom chats that
    /// died have `left` these words.
    fn passes_on(&mut self, left: &[Word]) {
        self.let_go();
        left.iter().for_each(|word| self.puts(word));
    }

    /// The file its chat's word is in.
    fn word(&self) -> Option<PathBuf> {
        Some(self.words.as_ref()?.join(format!("{}.json", self.chat)))
    }

    /// Whether `other` is about this folder, one around it or one in it.
    fn meets(&self, other: &Word) -> bool {
        self.path.starts_with(&other.folder) || other.folder.starts_with(&self.path)
    }

    /// Lets go of it, or waits for it no longer: the word first, that nobody is
    /// told of one gone.
    fn let_go(&mut self) {
        if (self.held.is_some() || self.waits)
            && let Some(path) = self.word()
        {
            let _ = std::fs::remove_file(path);
        }
        (self.waits, self.way) = (false, None);
        self.held = None;
    }
}

impl Folder {
    /// Whether this chat holds it.
    pub(super) fn is_held(&self) -> bool {
        self.held.is_some()
    }

    /// Where this chat holds it, the id of the agent that has it, none where files
    /// are put back, and whether that only reads.
    pub(super) fn holder(&self) -> Option<(Option<&str>, bool)> {
        let Held { word, .. } = self.held.as_ref()?;
        Some((word.id.as_deref(), word.reads))
    }

    /// Can an idle chat write here now? Drop the locks immediately, without
    /// joining the queue or changing any chat's notice.
    pub(super) fn free_to_edit(&self) -> bool {
        !self.waits && (self.words.is_none() || matches!(locked(&self.path, false), Ok(Some(_))))
    }

    /// An agent told of work beside its turns that no message was sent for.
    pub(super) fn wants(&mut self) {
        self.wanted = true;
    }

    /// Whether it is asked for at each look, for such work.
    pub(super) fn is_wanted(&self) -> bool {
        self.wanted
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        self.let_go();
    }
}

/// Holds `folder` for one that puts files back there with no chat open, until
/// what this gives is dropped: none where an agent is at work there.
pub(super) fn hold(folder: &Path) -> Option<Locks> {
    let folder = folder.canonicalize().unwrap_or_else(|_| folder.to_owned());
    // Where it cannot be held a chat would go on all the same.
    locked(&folder, false).unwrap_or_else(|_| Some(Locks(Vec::new())))
}

/// The locks that hold `folder`, alone or with others that only read: none
/// where another has it, one around it or one in it. ⚠ Those around it are
/// shared, so that two chats can work side by side below one.
fn locked(folder: &Path, reads: bool) -> std::io::Result<Option<Locks>> {
    let mut locks = Locks(Vec::new());
    for one in folder.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let own = one == folder;
        let took = File::open(one)
            .map_err(TryLockError::Error)
            .and_then(|file| {
                if own && !reads {
                    file.try_lock()?;
                } else {
                    file.try_lock_shared()?;
                }
                Ok(file)
            });
        match took {
            Ok(file) => locks.0.push(file),
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(why)) if own => return Err(why),
            // One around it that cannot be read or locked keeps nobody out.
            Err(TryLockError::Error(_)) => {}
        }
    }
    Ok(Some(locks))
}

/// The words in the folder `words`, each with its file.
fn words_in(words: &Path) -> Vec<(PathBuf, Word)> {
    let files = std::fs::read_dir(words).into_iter().flatten().flatten();
    let paths = files.map(|file| file.path());
    let read = paths.filter_map(|path| {
        let word = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
        Some((path, word))
    });
    read.collect()
}

impl Chat<'_> {
    /// What this chat says of the folder while the agent in `seat` works there
    /// in a turn, or, with none, while files are put back.
    fn word(&self, seat: Option<&Seat>) -> Word {
        Word {
            chat: self.folder.chat.clone(),
            folder: self.folder.path.clone(),
            since: now(),
            agent: seat.map(|seat| seat.title.clone()),
            id: seat.map(|seat| seat.id.clone()),
            beside: false,
            reads: seat.is_some_and(|seat| self.reviews(&seat.id) && self.review_ready(seat)),
            processes: self.seats.iter().map(|seat| seat.agent.id()).collect(),
            waits: None,
        }
    }

    /// Holds the folder for the agent in `slot`, or, with none, to put files
    /// back, and waits while another chat has it. False where the person would
    /// not wait, which is said as `wait` has it.
    pub(super) fn holds(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: Option<usize>,
        wait: &Wait,
    ) -> Result<bool> {
        let word = self.word(slot.and_then(|slot| self.seat(slot).ok()));
        // One that is asked for later has one that sorts behind it.
        let asked = uuid::Uuid::now_v7().to_string();
        let mut told: Option<Option<String>> = None;
        let left = loop {
            let since = now();
            let by = match self.folder.take(
                Word {
                    since,
                    ..word.clone()
                },
                &asked,
            ) {
                Took::Held(left) => break left,
                Took::Unable(why) => {
                    self.folder.let_go();
                    if !std::mem::replace(&mut self.folder.said, true) {
                        screen.aside(&format!(
                            "(⚠ another chat could work in this folder at the same time: it cannot \
                             be held: {})",
                            printable(&why)
                        ))?;
                    }
                    return Ok(true);
                }
                Took::Taken(by) => Some(by),
                Took::Later => None,
            };
            if let Some(by) = by
                && let chat = by.as_ref().map(|by| by.chat.clone())
                && told.as_ref() != Some(&chat)
            {
                let goes = by.map_or_else(
                    || "another chat is at work in this folder, one around it or one in it".into(),
                    |by| by.told(&self.folder.path, now()),
                );
                screen.aside(&format!(
                    "({goes}: {} until that is over. Ctrl-C stops waiting)",
                    wait.waits()
                ))?;
                told = Some(chat);
            }
            if !self.waits(screen, LOOK, wait)? {
                self.folder.let_go();
                return Ok(false);
            }
        };
        if !self.outlives(screen, left, wait)? {
            return Ok(false);
        }
        if told.is_some() {
            screen.aside("(the folder is free: going on)")?;
        }
        Ok(true)
    }

    /// Waits a moment, keeping what comes. False where the person would not
    /// wait on, which is said as `wait` has it.
    pub(super) fn waits(
        &mut self,
        screen: &mut Output<'_, '_>,
        long: Duration,
        Wait(_, not): &Wait,
    ) -> Result<bool> {
        // What is said of who works here changes while it waits.
        self.shows(screen);
        let until = Instant::now() + long;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(Event::Interrupt) => {
                    screen.aside(&format!("(no longer waiting: {not})"))?;
                    return Ok(false);
                }
                Ok(Event::Typed(text, _)) if super::names::quits(&text) => {
                    self.leaving = Some(Leaving::Soon);
                    screen.aside(&format!("(no longer waiting: {not}, and the chat ends)"))?;
                    return Ok(false);
                }
                Ok(event) => self.deferred.push_back(event),
                Err(RecvTimeoutError::Timeout) => return Ok(true),
                Err(RecvTimeoutError::Disconnected) => bail!(INPUT_LOST),
            }
        }
    }

    /// Waits for what the chats that `left` these words when they died still
    /// have running, and says that what they did may be half done. False where
    /// the person would not wait, which is said as `wait` has it: what still
    /// runs can still write, so nobody works here before it has ended.
    fn outlives(
        &mut self,
        screen: &mut Output<'_, '_>,
        left: Vec<Word>,
        wait: &Wait,
    ) -> Result<bool> {
        let until = Instant::now() + DYING;
        let runs = || {
            let mut processes = left.iter().flat_map(|word| &word.processes);
            processes.any(|&id| runs(id))
        };
        if runs() {
            screen.aside(&format!(
                "(the agents of a chat that was cut short are ending: {} until they have. Ctrl-C \
                 stops waiting)",
                wait.waits()
            ))?;
        }
        while runs() && Instant::now() < until {
            if !self.waits(screen, LOOK, wait)? {
                self.folder.passes_on(&left);
                return Ok(false);
            }
        }
        for word in left {
            if word.chat == self.folder.chat {
                continue;
            }
            let agent = word.agent.as_deref().map(printable);
            let line = match agent {
                Some(agent) => format!(
                    "Another chat was cut short while {agent} was at work in this folder: what it \
                     did there may be half done"
                ),
                None => {
                    "Another chat was cut short while files were put back in this folder: that \
                         may be half done"
                        .to_owned()
                }
            };
            screen.note(&format!("(⚠ {line})"))?;
            self.tell_all(screen, line, "of", json!(word.chat))?;
        }
        Ok(true)
    }

    /// Lets go of the folder, no turn going on, unless an agent has something
    /// going on beside its turns. ⚠ What one began by itself since found the
    /// folder let go: it is taken for that as soon as it is free.
    pub(super) fn rests(&mut self) {
        let goes = |seat: &&Seat| !seat.keeps_waiting(false).is_empty();
        let Some(held) = &self.folder.held else {
            if self.folder.wanted {
                let word = self.seats.iter().find(goes).map(|seat| Word {
                    beside: true,
                    ..self.word(Some(seat))
                });
                match word {
                    Some(word) => self.folder.takes_free(word),
                    None => self.folder.wanted = false,
                }
            }
            return;
        };
        let Some(seat) = self.seats.iter().find(goes) else {
            self.folder.let_go();
            return;
        };
        let word = Word {
            agent: Some(seat.title.clone()),
            id: Some(seat.id.clone()),
            beside: true,
            ..held.word.clone()
        };
        if word != held.word
            && let Some(Held { locks, .. }) = self.folder.held.take()
        {
            self.folder.says(locks, word);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(chat: &str, folder: &Path, reads: bool) -> Word {
        Word {
            chat: chat.to_owned(),
            folder: folder.to_owned(),
            since: 100,
            agent: Some("Fake".to_owned()),
            id: None,
            beside: false,
            reads,
            processes: Vec::new(),
            waits: None,
        }
    }

    /// What the chat `chat` says as it works in `folder`.
    fn word_of(chat: &str, folder: &Folder) -> Word {
        word(chat, &folder.path, false)
    }

    /// A folder of the test's own, with `a` and `a/b` and `c` in it.
    fn scratch() -> PathBuf {
        let name = format!("telmoni-folder-{}", uuid::Uuid::now_v7());
        let dir = std::env::temp_dir().join(name);
        for one in ["a/b", "c"] {
            std::fs::create_dir_all(dir.join(one)).unwrap();
        }
        dir.canonicalize().unwrap()
    }

    /// One works in a folder at a time, and in none around it or in it; two can
    /// work side by side, and read together.
    #[test]
    fn one_chat_works_in_a_folder_and_in_what_is_around_it() {
        let dir = scratch();
        let words = Some(dir.join("words"));
        let at = |chat: &str, path: &str| Folder::new(words.clone(), &dir.join(path), chat);
        let takes = |folder: &mut Folder, reads: bool| {
            let word = word(&folder.chat, &folder.path, reads);
            let took = folder.take(word, "1");
            match took {
                Took::Held(left) => {
                    assert_eq!(left, []);
                    None
                }
                Took::Taken(by) => {
                    // It asks once: nobody waits for one that does not.
                    folder.let_go();
                    Some(by.unwrap().chat)
                }
                Took::Later => panic!("nobody asked before"),
                Took::Unable(why) => panic!("{why}"),
            }
        };
        let mut one = at("1", "a");
        assert_eq!(takes(&mut one, false), None);
        for place in ["a", "a/b", "."] {
            for reads in [false, true] {
                // What is around it can be read meanwhile.
                let kept_out = place != "." || !reads;
                let by = takes(&mut at("2", place), reads);
                assert_eq!(by.is_some(), kept_out, "{place} {reads}: {by:?}");
            }
        }
        let mut beside = at("3", "c");
        assert_eq!(takes(&mut beside, false), None);
        // Asked for again by the one that has it, it stays held.
        assert_eq!(takes(&mut one, false), None);
        assert_eq!(takes(&mut at("2", "a"), false), Some("1".to_owned()));
        one.let_go();
        let (mut first, mut second) = (at("4", "a"), at("5", "a"));
        assert_eq!(takes(&mut first, true), None);
        assert_eq!(takes(&mut second, true), None);
        assert_eq!(takes(&mut one, false), Some("4".to_owned()));
        // One that reads is to write: only once nobody else reads.
        assert_eq!(takes(&mut first, false), Some("5".to_owned()));
        drop(second);
        assert_eq!(takes(&mut first, false), None);
        drop((one, first, beside));
        assert_eq!(std::fs::read_dir(dir.join("words")).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What a chat that died had said is found by the one that works there
    /// next, once; that of one that lives, elsewhere or reading, is left.
    #[test]
    fn the_word_of_a_chat_that_died_is_found_once() {
        let dir = scratch();
        let words = dir.join("words");
        let says = |word: &Word| {
            let text = serde_json::to_string(word).unwrap();
            write(&words.join(format!("{}.json", word.chat)), &text).unwrap();
        };
        let died = [
            word("1", &dir.join("a"), false),
            word("2", &dir.join("a/b"), false),
            word("3", &dir, false),
        ];
        died.iter().for_each(&says);
        says(&word("4", &dir.join("c"), false));
        says(&word("5", &dir, true));
        let mut folder = Folder::new(Some(words.clone()), &dir.join("a"), "6");
        let its = word("6", &folder.path, false);
        let mut found = match folder.take(its.clone(), "1") {
            Took::Held(left) => left,
            _ => panic!("nobody holds it"),
        };
        found.sort_by(|a, b| a.chat.cmp(&b.chat));
        assert_eq!(found, died);
        folder.let_go();
        assert!(matches!(folder.take(its, "1"), Took::Held(left) if left.is_empty()));
        drop(folder);
        // One that only read left nothing half done: it is not told of, and
        // its word goes with the folder it read.
        let of = |words: &Path| {
            let mut chats: Vec<_> = words_in(words).into_iter().map(|(_, w)| w.chat).collect();
            chats.sort();
            chats
        };
        assert_eq!(of(&words), ["4", "5"]);
        let mut around = Folder::new(Some(words.clone()), &dir, "8");
        let took = around.take(word("8", &dir, false), "1");
        assert!(matches!(took, Took::Held(left) if left == [word("4", &dir.join("c"), false)]));
        assert_eq!(of(&words), ["8"]);
        drop(around);
        // One that reads cannot tell whether who works below still lives.
        died.iter().for_each(&says);
        let mut folder = Folder::new(Some(words), &dir.join("a"), "7");
        let took = folder.take(word("7", &folder.path, true), "1");
        let Took::Held(mut left) = took else {
            panic!("nobody holds it");
        };
        left.sort_by(|a, b| a.chat.cmp(&b.chat));
        assert_eq!(left, [died[0].clone(), died[2].clone()]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Whoever asked for a folder first goes first, however often another asks;
    /// one that does not come once it can is waited for a moment alone.
    #[test]
    fn who_asked_for_a_folder_first_goes_first() {
        let dir = scratch();
        let words = dir.join("words");
        let at = |chat: &str| Folder::new(Some(words.clone()), &dir.join("a"), chat);
        let asks = |folder: &mut Folder, asked: &str, reads: bool| {
            let word = word(&folder.chat, &folder.path, reads);
            match folder.take(word, asked) {
                Took::Held(left) => {
                    assert_eq!(left, []);
                    "held".to_owned()
                }
                Took::Taken(by) => format!("taken by {}", by.unwrap().chat),
                Took::Later => "later".to_owned(),
                Took::Unable(why) => panic!("{why}"),
            }
        };
        let (mut one, mut two, mut three) = (at("1"), at("2"), at("3"));
        assert_eq!(asks(&mut one, "1", false), "held");
        assert_eq!(asks(&mut three, "3", false), "taken by 1");
        assert_eq!(asks(&mut two, "2", false), "taken by 1");
        one.let_go();
        // It asks again, as with its next message.
        assert_eq!(asks(&mut one, "4", false), "later");
        assert_eq!(asks(&mut three, "3", false), "later");
        assert_eq!(asks(&mut two, "2", false), "held");
        assert_eq!(asks(&mut one, "4", false), "taken by 2");
        two.let_go();
        assert_eq!(asks(&mut one, "4", false), "later");
        // The third does not come, as one that died or was stopped would not.
        std::thread::sleep(TURN);
        assert_eq!(asks(&mut one, "4", false), "held");
        let of = |chat: &str| words.join(format!("{chat}.json"));
        assert!(!of("3").exists());
        // It does after all, and keeps its place.
        assert_eq!(asks(&mut three, "3", false), "taken by 1");
        assert!(of("3").exists());
        one.let_go();
        assert_eq!(asks(&mut one, "5", false), "later");
        // One that waits no longer keeps nobody waiting.
        three.let_go();
        assert!(!of("3").exists());
        assert_eq!(asks(&mut one, "5", false), "held");
        // Those that only read go together, and wait for one that writes.
        one.let_go();
        assert_eq!(asks(&mut one, "6", true), "held");
        assert_eq!(asks(&mut two, "7", false), "taken by 1");
        assert_eq!(asks(&mut three, "8", true), "later");
        two.let_go();
        assert_eq!(asks(&mut three, "8", true), "held");
        drop((one, two, three));
        assert_eq!(std::fs::read_dir(&words).unwrap().count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What chats that died had said stands for whoever works here next, where
    /// this one would not wait for their agents to end.
    #[test]
    fn what_was_not_waited_for_is_there_for_the_next() {
        let dir = scratch();
        let words = Some(dir.join("words"));
        let died = word("1", &dir, false);
        let mut one = Folder::new(words.clone(), &dir, "2");
        one.puts(&died);
        // ⚠ Its name comes from a file: it leads to no other folder.
        one.puts(&word("../3", &dir, false));
        assert!(!dir.join("3.json").exists());
        let takes = |folder: &mut Folder| match folder.take(word("2", &dir, false), "1") {
            Took::Held(left) => left,
            _ => panic!("nobody holds it"),
        };
        let left = takes(&mut one);
        assert_eq!(left, std::slice::from_ref(&died));
        one.passes_on(&left);
        assert!(!one.is_held());
        assert_eq!(takes(&mut one), [died]);
        drop(one);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What began with no message takes a folder that nobody has and of which
    /// nobody has said a word: it waits for nobody, and takes nobody's place.
    #[test]
    fn what_began_with_no_message_takes_only_a_free_folder() {
        let dir = scratch();
        let words = dir.join("words");
        let at = |chat: &str, path: &str| Folder::new(Some(words.clone()), &dir.join(path), chat);
        let takes = |folder: &mut Folder, reads: bool| {
            let word = Word {
                beside: true,
                ..word(&folder.chat, &folder.path, reads)
            };
            folder.takes_free(word);
            folder.is_held()
        };
        let said = || {
            let mut chats: Vec<_> = words_in(&words).into_iter().map(|(_, w)| w.chat).collect();
            chats.sort();
            chats
        };
        let mut one = at("1", "a");
        assert!(takes(&mut one, false));
        let word = &words_in(&words)[0].1;
        assert_eq!(
            (word.chat.as_str(), word.beside, &word.waits),
            ("1", true, &None)
        );
        // Another has it, or one around it or in it: it is left to that, and
        // nothing says that this one waits.
        for place in ["a", "a/b", "."] {
            for reads in [false, true] {
                assert!(!takes(&mut at("2", place), reads), "{place} {reads}");
            }
        }
        assert_eq!(said(), ["1"]);
        one.let_go();
        // One that asked for it goes first.
        let mut two = at("2", "a");
        two.asks(word_of("2", &two), "1");
        assert!(!takes(&mut one, false));
        assert_eq!(said(), ["2"]);
        two.let_go();
        // What a chat that died had said is for a message to find: that one is
        // told, and waits for the agents of the other to end.
        let died = word_of("3", &at("3", "a/b"));
        one.puts(&died);
        assert!(!takes(&mut one, false));
        assert_eq!(said(), ["3"]);
        std::fs::remove_file(words.join("3.json")).unwrap();
        // Nobody has it and nothing is said of it: it is taken, and let go as
        // any other.
        assert!(takes(&mut one, false));
        one.let_go();
        assert!(!one.is_held() && said().is_empty());
        // A chat that holds nothing takes nothing.
        let mut none = Folder::new(None, &dir.join("a"), "4");
        assert!(!takes(&mut none, false));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Who waits is told what goes on, where and since when.
    #[test]
    fn who_waits_is_told_for_what() {
        let here = Path::new("/work");
        let base = word("1-2", here, false);
        let told = |word: &Word| word.told(here, 100 + 180);
        assert_eq!(
            told(&base),
            "Fake is at work in this folder, in chat 1-2, begun 3m ago"
        );
        let inside = Word {
            folder: "/work/a".into(),
            reads: true,
            ..base.clone()
        };
        assert_eq!(
            told(&inside),
            "Fake reviews in /work/a, in chat 1-2, begun 3m ago"
        );
        let beside = Word {
            beside: true,
            ..base.clone()
        };
        assert!(told(&beside).starts_with("Fake has work going on beside its turns in this"));
        let back = Word {
            agent: None,
            ..base
        };
        assert!(told(&back).starts_with("files are being put back in this folder"));
    }
}
