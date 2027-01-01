//! The message box: what is being typed, and the cursor in it.

use super::Key;

/// What is being typed, on either side of the cursor.
#[derive(Default)]
pub(super) struct Input {
    pub(super) before: String,
    pub(super) after: String,
}

impl Input {
    pub(super) fn is_empty(&self) -> bool {
        self.before.is_empty() && self.after.is_empty()
    }

    /// All of it, which leaves nothing.
    pub(super) fn take(&mut self) -> String {
        let after = std::mem::take(&mut self.after);
        std::mem::take(&mut self.before) + &after
    }

    /// Where the word before the cursor begins.
    fn word(&self) -> usize {
        let word = self.before.trim_end();
        let blank = word.char_indices().rfind(|(_, c)| c.is_whitespace());
        blank.map_or(0, |(at, c)| at + c.len_utf8())
    }

    fn back_to(&mut self, at: usize) {
        self.after.insert_str(0, &self.before[at..]);
        self.before.truncate(at);
    }

    fn on_to(&mut self, at: usize) {
        self.before.extend(self.after.drain(..at));
    }

    /// Moves the cursor, or deletes, as `key` has it.
    pub(super) fn edit(&mut self, key: &Key) {
        match key {
            Key::Backspace => {
                self.before.pop();
            }
            Key::Delete if !self.after.is_empty() => {
                self.after.remove(0);
            }
            Key::Word => self.before.truncate(self.word()),
            Key::Rest => self.after.clear(),
            Key::Clear => *self = Self::default(),
            Key::Left => {
                let last = self.before.char_indices().next_back();
                self.back_to(last.map_or(0, |(at, _)| at));
            }
            Key::Right => self.on_to(self.after.chars().next().map_or(0, char::len_utf8)),
            Key::WordLeft => self.back_to(self.word()),
            Key::WordRight => {
                let word = self.after.trim_start();
                let blanks = self.after.len() - word.len();
                self.on_to(blanks + word.find(char::is_whitespace).unwrap_or(word.len()));
            }
            Key::Home => self.back_to(0),
            Key::End => self.on_to(self.after.len()),
            _ => {}
        }
    }
}
