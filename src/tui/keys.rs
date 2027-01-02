//! Reads the keys out of what a terminal sends. Which bytes stand for which key
//! was learnt from Crossterm's parser (MIT, Copyright (c) 2019 Timon).

/// Keys the interactive screen uses. The terminal owns Ctrl-C and EOF.
pub enum Key {
    /// A key with no editing action still dismisses an exit warning.
    Other,
    Text(char),
    Backspace,
    Delete,
    /// Deletes the word before the cursor.
    Word,
    /// Deletes what is behind the cursor.
    Rest,
    Clear,
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    Next,
    Replies,
    Details,
    Copy,
    /// Another mode of the agent that the next message goes to.
    Mode,
    /// The terminal draws signs twice as wide that most draw as wide as any.
    Wide,
    /// One row of the chat. Most terminals send these for the mouse wheel too.
    Up,
    Down,
    PageUp,
    PageDown,
    /// Ctrl+End follows the chat. End alone moves in the draft.
    Bottom,
    Enter,
}

/// The longest sequence that is looked at. None of a key is near that.
const LONGEST: usize = 32;

/// A character or a key may straddle reads.
#[derive(Default)]
pub(super) struct Keys {
    sequence: Vec<u8>,
    character: Vec<u8>,
}

impl Keys {
    /// Nothing has come for a while: an Esc on its own was that key, and is no
    /// part of what comes next.
    pub(super) fn quiet(&mut self) -> bool {
        if self.sequence == [27] {
            self.sequence.clear();
            return true;
        }
        false
    }

    pub(super) fn take(&mut self, byte: u8) -> Option<Key> {
        if byte == 27 {
            self.character.clear();
            self.sequence = vec![27];
            return None;
        }
        // ⚠ No part of a sequence may pass for something typed, known or not.
        match self.sequence.as_slice() {
            [] => {}
            [_] => match byte {
                b'[' | b'O' => {
                    self.sequence.push(byte);
                    return None;
                }
                // A letter of more than a byte, with Alt.
                128.. => self.sequence.clear(),
                _ => {
                    self.sequence.clear();
                    return Some(with_alt(byte).unwrap_or(Key::Other));
                }
            },
            // Cut short by a key of its own.
            _ if byte < 32 => self.sequence.clear(),
            sequence => {
                // The Linux console has two before the letter of some keys.
                let goes_on = (32..64).contains(&byte) || byte == b'[' && sequence.len() == 2;
                if goes_on {
                    if sequence.len() < LONGEST {
                        self.sequence.push(byte);
                    }
                    return None;
                }
                let key = ended(&sequence[1..], byte);
                self.sequence.clear();
                return key;
            }
        }
        if byte.is_ascii() {
            self.character.clear();
        }
        match byte {
            b'\r' | b'\n' => Some(Key::Enter),
            b'\t' => Some(Key::Next),
            8 | 127 => Some(Key::Backspace),
            1 => Some(Key::Home),
            2 => Some(Key::Left),
            5 => Some(Key::End),
            6 => Some(Key::Right),
            7 => Some(Key::Replies),
            11 => Some(Key::Rest),
            15 => Some(Key::Details),
            21 => Some(Key::Clear),
            23 => Some(Key::Word),
            25 => Some(Key::Copy),
            0..=31 => Some(Key::Other),
            _ => {
                self.character.push(byte);
                let c = match std::str::from_utf8(&self.character) {
                    Ok(text) => text.chars().next(),
                    Err(error) if error.error_len().is_none() => return None,
                    Err(_) => Some(char::REPLACEMENT_CHARACTER),
                };
                self.character.clear();
                c.map(Key::Text)
            }
        }
    }
}

/// The key that sends `byte` with Alt held, which some terminals send for a
/// word with the arrows too.
fn with_alt(byte: u8) -> Option<Key> {
    match byte {
        b'b' => Some(Key::WordLeft),
        b'f' => Some(Key::WordRight),
        8 | 127 => Some(Key::Word),
        _ => None,
    }
}

/// The key whose sequence opens with `begun`, past its Esc, and ends in `last`.
fn ended(begun: &[u8], last: u8) -> Option<Key> {
    let (kind, numbers) = begun.split_first()?;
    let numbers = std::str::from_utf8(numbers).ok()?;
    if last == b'R' {
        return (numbers == "2;3").then_some(Key::Wide);
    }
    let all = || numbers.split(';').map(|number| number.split(':').next());
    let mut read = Vec::new();
    for number in all().flatten() {
        read.push(match number {
            "" => 1,
            number => number.parse::<u8>().ok()?,
        });
    }
    // One more than the sum of Shift 1, Alt 2, Ctrl 4 and others.
    let held = read.get(1).map_or(0, |held| held.saturating_sub(1));
    let word = held & (2 | 4) != 0;
    let end = if held & 4 != 0 { Key::Bottom } else { Key::End };
    match (kind, last) {
        (_, b'A') => Some(Key::Up),
        (_, b'B') => Some(Key::Down),
        (_, b'C') if word => Some(Key::WordRight),
        (_, b'D') if word => Some(Key::WordLeft),
        (_, b'C') => Some(Key::Right),
        (_, b'D') => Some(Key::Left),
        // As rxvt has them with Ctrl.
        (b'O', b'c') => Some(Key::WordRight),
        (b'O', b'd') => Some(Key::WordLeft),
        (b'[', b'^') if numbers == "8" => Some(Key::Bottom),
        (_, b'H') => Some(Key::Home),
        (_, b'F') => Some(end),
        (b'O', b'M') => Some(Key::Enter),
        (b'[', b'Z') => Some(Key::Mode),
        (b'[', b'~') => match read.first()? {
            1 | 7 => Some(Key::Home),
            4 | 8 => Some(end),
            3 => Some(Key::Delete),
            5 => Some(Key::PageUp),
            6 => Some(Key::PageDown),
            _ => Some(Key::Other),
        },
        _ => Some(Key::Other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Esc does nothing, and takes nothing that is typed after it.
    #[test]
    fn a_key_after_esc_is_typed() {
        let mut keys = Keys::default();
        assert!(keys.take(27).is_none());
        assert!(keys.quiet());
        assert!(matches!(keys.take(b'b'), Some(Key::Text('b'))));
        // A sequence that is still coming is not cut.
        assert!(keys.take(27).is_none() && keys.take(b'[').is_none());
        assert!(!keys.quiet());
        assert!(matches!(keys.take(b'D'), Some(Key::Left)));
        assert!(matches!(keys.take(12), Some(Key::Other)));
        let mut key = |bytes: &str| bytes.bytes().find_map(|byte| keys.take(byte));
        for sequence in ["\x1b[1;5F", "\x1b[4;5~", "\x1b[8;5~", "\x1b[8^"] {
            assert!(matches!(key(sequence), Some(Key::Bottom)));
        }
        for sequence in ["\x1b[F", "\x1bOF", "\x1b[4~", "\x1b[8~", "\x05"] {
            assert!(matches!(key(sequence), Some(Key::End)));
        }
    }
}
