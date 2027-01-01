//! Reads the keys out of what a terminal sends. Which bytes stand for which key
//! was learnt from Crossterm's parser (MIT, Copyright (c) 2019 Timon).

/// Keys the interactive screen uses. The terminal owns Ctrl-C and EOF.
pub enum Key {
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
    /// Another mode of the agent that the next message goes to.
    Mode,
    /// The terminal draws signs twice as wide that most draw as wide as any.
    Wide,
    /// One row of the chat. Most terminals send these for the mouse wheel too.
    Up,
    Down,
    PageUp,
    PageDown,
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
    pub(super) fn quiet(&mut self) {
        if self.sequence == [27] {
            self.sequence.clear();
        }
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
                    return with_alt(byte);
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
            11 => Some(Key::Rest),
            21 => Some(Key::Clear),
            23 => Some(Key::Word),
            0..=31 => None,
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
    if numbers == "2;3" && last == b'R' {
        return Some(Key::Wide);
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
        (_, b'H') => Some(Key::Home),
        (_, b'F') => Some(Key::End),
        (b'O', b'M') => Some(Key::Enter),
        (b'[', b'Z') => Some(Key::Mode),
        (b'[', b'~') => match read.first()? {
            1 | 7 => Some(Key::Home),
            4 | 8 => Some(Key::End),
            3 => Some(Key::Delete),
            5 => Some(Key::PageUp),
            6 => Some(Key::PageDown),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `bytes` as keys, each by a short name, given one at a time.
    fn read(bytes: &[u8]) -> String {
        let mut keys = Keys::default();
        let mut read = String::new();
        for key in bytes.iter().filter_map(|&byte| keys.take(byte)) {
            read.push_str(match key {
                Key::Text(c) => {
                    read.push(c);
                    continue;
                }
                Key::Backspace => "<back>",
                Key::Delete => "<delete>",
                Key::Word => "<word>",
                Key::Rest => "<rest>",
                Key::Clear => "<clear>",
                Key::Left => "<left>",
                Key::Right => "<right>",
                Key::WordLeft => "<word left>",
                Key::WordRight => "<word right>",
                Key::Home => "<home>",
                Key::End => "<end>",
                Key::Next => "<next>",
                Key::Mode => "<mode>",
                Key::Wide => "<wide>",
                Key::Up => "<up>",
                Key::Down => "<down>",
                Key::PageUp => "<page up>",
                Key::PageDown => "<page down>",
                Key::Enter => "<enter>",
            });
        }
        read
    }

    /// Terminals send different bytes for the same key.
    #[test]
    fn a_key_is_the_same_from_any_terminal() {
        for (key, sent) in [
            ("<left>", &["\x1b[D", "\x1bOD", "\x1b[1;2D", "\x02"][..]),
            ("<right>", &["\x1b[C", "\x1bOC", "\x1b[1;1C", "\x06"]),
            ("<up>", &["\x1b[A", "\x1bOA"]),
            ("<down>", &["\x1b[B", "\x1bOB"]),
            (
                "<word left>",
                &["\x1b[1;5D", "\x1b[1;3D", "\x1bb", "\x1bOd"],
            ),
            (
                "<word right>",
                &["\x1b[1;5C", "\x1b[1;3C", "\x1bf", "\x1bOc"],
            ),
            (
                "<home>",
                &["\x1b[H", "\x1bOH", "\x1b[1~", "\x1b[7~", "\x01"],
            ),
            ("<end>", &["\x1b[F", "\x1bOF", "\x1b[4~", "\x1b[8~", "\x05"]),
            ("<delete>", &["\x1b[3~", "\x1b[3;5~"]),
            ("<page up>", &["\x1b[5~"]),
            ("<page down>", &["\x1b[6~"]),
            ("<mode>", &["\x1b[Z", "\x1b[1;2Z"]),
            ("<back>", &["\x7f", "\x08"]),
            ("<word>", &["\x17", "\x1b\x7f", "\x1b\x08"]),
            ("<rest>", &["\x0b"]),
            ("<clear>", &["\x15"]),
            ("<enter>", &["\r", "\n", "\x1bOM"]),
            ("<wide>", &["\x1b[2;3R"]),
        ] {
            for sent in sent {
                let all = format!("a{sent}é");
                assert_eq!(read(all.as_bytes()), format!("a{key}é"), "{sent:?}");
            }
        }
    }

    /// ⚠ What is no key here types nothing: an answer could be made of it.
    #[test]
    fn a_sequence_that_is_not_known_types_nothing() {
        let long = format!("\x1b[{}y", "1;".repeat(90));
        for sent in [
            "\x1b[[A",
            "\x1b[15~",
            "\x1bOP",
            "\x1b[200~",
            "\x1b[I",
            "\x1b[?62;1c",
            "\x1b[?2026;2$y",
            "\x1b[1;2R",
            "\x1b[999999999;5~",
            "\x1b[<0;10;10M",
            "\x1by",
            "\x1b\r",
            "\x1b\x1b",
            long.as_str(),
        ] {
            assert_eq!(read(format!("a{sent}\x1b[Cb").as_bytes()), "a<right>b");
        }
        // One cut short takes no key with it.
        assert_eq!(read(b"a\x1b[1\rb"), "a<enter>b");
        assert_eq!(read("\x1bé\u{1f600}".as_bytes()), "é\u{1f600}");
        assert_eq!(read(b"\xffa"), "\u{fffd}a");
    }

    /// Esc does nothing, and takes nothing that is typed after it.
    #[test]
    fn a_key_after_esc_is_typed() {
        let mut keys = Keys::default();
        assert!(keys.take(27).is_none());
        keys.quiet();
        assert!(matches!(keys.take(b'b'), Some(Key::Text('b'))));
        // A sequence that is still coming is not cut.
        assert!(keys.take(27).is_none() && keys.take(b'[').is_none());
        keys.quiet();
        assert!(matches!(keys.take(b'D'), Some(Key::Left)));
    }
}
