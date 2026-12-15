//! The bytes a terminal sends, read as keys and pastes, never passing on
//! what is unfinished or refused as typing. ⚠ Only a bracketed paste is known.

use std::time::{Duration, Instant};

/// A key the person pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    Char(char),
    Enter,
    Tab,
    BackTab,
    Backspace,
    Esc,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    F(u8),
}

/// The keys held with it, as far as the terminal says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) shift: bool,
    pub(crate) alt: bool,
    pub(crate) ctrl: bool,
}

impl Held {
    const CTRL: Self = Self {
        shift: false,
        alt: false,
        ctrl: true,
    };

    /// The modifiers a sequence's second parameter names, one more than their
    /// bits (shift 1, alt 2, ctrl 4); none for a bit this does not read.
    const fn from_parameter(parameter: u16) -> Option<Self> {
        if parameter < 1 || parameter > 8 {
            return None;
        }
        let bits = parameter - 1;
        Some(Self {
            shift: bits & 1 != 0,
            alt: bits & 2 != 0,
            ctrl: bits & 4 != 0,
        })
    }
}

/// What the terminal sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Input {
    Key(Key, Held),
    /// A bracketed paste, whole, each line ending in `\n`.
    Paste(String),
    /// A paste larger than is kept, dropped through its end marker.
    PasteRefused,
    /// A sequence this decoder does not read, dropped.
    Unknown,
    /// A byte that begins no UTF-8 character, dropped.
    Invalid,
    /// A broken sequence may continue after any delay. Only Ctrl-C is
    /// accepted for the rest of this input stream.
    Lost,
}

/// An input, with when the reader got its first byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Received {
    pub(crate) input: Input,
    pub(crate) at: Instant,
}

/// How long a lone Esc waits for a sequence it may begin.
pub(crate) const ESC_WAIT: Duration = Duration::from_millis(100);

/// The most of one paste that is kept.
pub(crate) const PASTE_MOST: usize = 1 << 20;

/// The longest escape sequence read.
const SEQUENCE_MOST: usize = 64;

const CTRL_C: u8 = 0x03;

const ESC: u8 = 0x1b;
const PASTE_END: &[u8] = b"\x1b[201~";

/// Reads keys and pastes from the bytes a terminal sends, read by read.
pub(crate) struct Decoder {
    pending: Vec<u8>,
    /// When the first pending byte was read.
    since: Option<Instant>,
    paste: Option<Paste>,
    framing: Framing,
    esc_wait: Duration,
    paste_most: usize,
}

enum Framing {
    Ready,
    /// A lone Esc was delivered, but a late sequence may follow it.
    AfterEsc(Instant),
    Lost,
}

/// A bracketed paste begun and not yet ended.
struct Paste {
    kept: Vec<u8>,
    refused: bool,
    at: Instant,
}

/// What the front of the pending bytes is.
enum Parsed {
    /// An input, and how many bytes it took.
    Done(Input, usize),
    /// The start of a paste, and how many bytes its marker took.
    PasteStart(usize),
    /// Too little to tell yet.
    More,
}

impl Decoder {
    pub(crate) const fn new(esc_wait: Duration, paste_most: usize) -> Self {
        Self {
            pending: Vec::new(),
            since: None,
            paste: None,
            framing: Framing::Ready,
            esc_wait,
            paste_most,
        }
    }

    /// The inputs `bytes`, read at `at`, complete.
    pub(crate) fn feed(&mut self, bytes: &[u8], at: Instant) -> Vec<Received> {
        // What waited past its deadline is settled before more can join it.
        let mut out = self.waited(at);
        let Some(first) = bytes.first() else {
            return out;
        };
        if let Framing::AfterEsc(esc) = self.framing {
            self.framing = Framing::Ready;
            if matches!(first, b'[' | b'O') {
                out.push(self.lose(esc));
            }
        }
        if matches!(self.framing, Framing::Lost) {
            interrupts(bytes, at, &mut out);
            return out;
        }
        if self.pending.is_empty() {
            self.since = Some(at);
        }
        self.pending.extend_from_slice(bytes);
        self.drain(at, false, &mut out);
        out
    }

    /// When a pending Esc stops waiting for the rest of a sequence.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        if self.paste.is_some() || self.pending.first() != Some(&ESC) {
            return None;
        }
        self.since.map(|since| since + self.esc_wait)
    }

    /// What pending bytes are once their deadline has passed at `now`.
    pub(crate) fn waited(&mut self, now: Instant) -> Vec<Received> {
        let mut out = Vec::new();
        if self.deadline().is_some_and(|deadline| deadline <= now) {
            self.drain(now, true, &mut out);
        }
        out
    }

    /// A pause can discard a delimiter, leaving the rest of a paste or key
    /// indistinguishable from typing.
    pub(crate) fn paused(&mut self, at: Instant) -> Vec<Received> {
        let first = match (self.paste.take(), &self.framing) {
            (Some(paste), _) => paste.at,
            // Retaking can discard just the bytes that would identify a late opener.
            (_, Framing::AfterEsc(esc)) => *esc,
            _ if !self.pending.is_empty() => self.since.unwrap_or(at),
            _ => return Vec::new(),
        };
        self.pending.clear();
        vec![self.lose(first)]
    }

    fn lose(&mut self, at: Instant) -> Received {
        self.framing = Framing::Lost;
        Received {
            input: Input::Lost,
            at,
        }
    }

    /// What is left once the input has ended: a paste never ended is
    /// refused, and a character never finished is invalid.
    pub(crate) fn closed(&mut self, at: Instant) -> Vec<Received> {
        let mut out = Vec::new();
        self.drain(at, true, &mut out);
        if let Some(paste) = self.paste.take() {
            self.pending.clear();
            out.push(Received {
                input: Input::PasteRefused,
                at: paste.at,
            });
        }
        if !self.pending.is_empty() {
            self.pending.clear();
            out.push(Received {
                input: Input::Invalid,
                at: self.since.unwrap_or(at),
            });
        }
        out
    }

    /// Whether a paste has begun and not ended: what arrives is its text.
    pub(crate) const fn pasting(&self) -> bool {
        self.paste.is_some()
    }

    fn drain(&mut self, at: Instant, waited: bool, out: &mut Vec<Received>) {
        loop {
            if self.paste.is_some() {
                if !self.pasted(out) {
                    return;
                }
                self.since = Some(at);
                continue;
            }
            let first = self.since.unwrap_or(at);
            let used = match parse(&self.pending, waited) {
                Parsed::More => return,
                Parsed::Done(Input::Lost, _) => {
                    out.push(self.lose(first));
                    interrupts(&self.pending, at, out);
                    self.pending.clear();
                    return;
                }
                Parsed::Done(input, used) => {
                    if waited && matches!(input, Input::Key(Key::Esc, _)) {
                        self.framing = Framing::AfterEsc(first);
                    }
                    out.push(Received { input, at: first });
                    used
                }
                Parsed::PasteStart(used) => {
                    self.paste = Some(Paste {
                        kept: Vec::new(),
                        refused: false,
                        at: first,
                    });
                    used
                }
            };
            self.pending.drain(..used.min(self.pending.len()));
            // Only one unfinished input is ever held between reads.
            self.since = Some(at);
        }
    }

    /// Takes in what of the paste has arrived: whether it ended.
    fn pasted(&mut self, out: &mut Vec<Received>) -> bool {
        let most = self.paste_most;
        let Some(paste) = self.paste.as_mut() else {
            return false;
        };
        let Some(end) = find(&self.pending, PASTE_END) else {
            // What may begin the end marker waits for the rest of it.
            let safe = self.pending.len().saturating_sub(PASTE_END.len() - 1);
            keep(paste, self.pending.drain(..safe).as_slice(), most);
            return false;
        };
        keep(paste, self.pending.get(..end).unwrap_or_default(), most);
        self.pending
            .drain(..(end + PASTE_END.len()).min(self.pending.len()));
        let input = if paste.refused {
            Input::PasteRefused
        } else {
            Input::Paste(lines(&paste.kept))
        };
        out.push(Received {
            input,
            at: paste.at,
        });
        self.paste = None;
        true
    }
}

fn interrupts(bytes: &[u8], at: Instant, out: &mut Vec<Received>) {
    for _ in bytes.iter().filter(|&&byte| byte == CTRL_C) {
        out.push(Received {
            input: Input::Key(Key::Char('c'), Held::CTRL),
            at,
        });
    }
}

/// Adds `bytes` to `paste`, counted before they are copied: one too many
/// refuses it and frees what it held.
fn keep(paste: &mut Paste, bytes: &[u8], most: usize) {
    if paste.refused {
        return;
    }
    if paste.kept.len().saturating_add(bytes.len()) > most {
        paste.refused = true;
        paste.kept = Vec::new();
        return;
    }
    paste.kept.extend_from_slice(bytes);
}

/// A paste's text, each line ending in `\n` as a terminal sends `\r`.
fn lines(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// What the front of `bytes` is; `waited` once its deadline has passed.
fn parse(bytes: &[u8], waited: bool) -> Parsed {
    match bytes.first() {
        None => Parsed::More,
        Some(&ESC) => escape(bytes, waited),
        Some(_) => plain(bytes, Held::default()),
    }
}

/// A key that begins with no escape, held with `held`.
fn plain(bytes: &[u8], held: Held) -> Parsed {
    let Some(&first) = bytes.first() else {
        return Parsed::More;
    };
    let ctrl = |c: u8| {
        let held = Held { ctrl: true, ..held };
        Parsed::Done(Input::Key(Key::Char(char::from(c)), held), 1)
    };
    match first {
        b'\r' => Parsed::Done(Input::Key(Key::Enter, held), 1),
        b'\t' => Parsed::Done(Input::Key(Key::Tab, held), 1),
        // Standalone eight-bit CSI and SS3 can introduce a sequence too.
        0x9b | 0x8f => Parsed::Done(Input::Lost, bytes.len()),
        0x7f | 0x08 => Parsed::Done(Input::Key(Key::Backspace, held), 1),
        0x00 => ctrl(b' '),
        0x01..=0x1a => ctrl(b'a' + first - 1),
        0x1c..=0x1f => ctrl(b'\\' + first - 0x1c),
        _ => character(bytes, held),
    }
}

/// One UTF-8 character, or why there is none.
fn character(bytes: &[u8], held: Held) -> Parsed {
    let width = match bytes.first() {
        Some(0x20..=0x7e) => 1,
        Some(0xc2..=0xdf) => 2,
        Some(0xe0..=0xef) => 3,
        Some(0xf0..=0xf4) => 4,
        _ => return Parsed::Done(Input::Invalid, 1),
    };
    let Some(encoded) = bytes.get(..width) else {
        let rest = bytes.get(1..).unwrap_or_default();
        if rest.iter().all(|byte| (0x80..=0xbf).contains(byte)) {
            return Parsed::More;
        }
        return Parsed::Done(Input::Invalid, 1);
    };
    match std::str::from_utf8(encoded)
        .ok()
        .and_then(|s| s.chars().next())
    {
        Some(c) => Parsed::Done(Input::Key(Key::Char(c), held), width),
        None => Parsed::Done(Input::Invalid, 1),
    }
}

/// What begins with an escape: a sequence, an Esc, or a key held with Alt.
fn escape(bytes: &[u8], waited: bool) -> Parsed {
    let alt = Held {
        alt: true,
        ..Held::default()
    };
    match bytes.get(1) {
        None if waited => Parsed::Done(Input::Key(Key::Esc, Held::default()), 1),
        None => Parsed::More,
        Some(b'[') => csi(bytes, waited),
        Some(b'O') => ss3(bytes, waited),
        // An Esc, and another that may begin a sequence.
        Some(&ESC) => Parsed::Done(Input::Key(Key::Esc, Held::default()), 1),
        Some(_) => match plain(bytes.get(1..).unwrap_or_default(), alt) {
            Parsed::Done(input, used) => Parsed::Done(input, used + 1),
            Parsed::More if waited => Parsed::Done(Input::Lost, bytes.len()),
            other => other,
        },
    }
}

/// A control sequence must end before any following byte counts as typing.
fn csi(bytes: &[u8], waited: bool) -> Parsed {
    let body = bytes.get(2..).unwrap_or_default();
    // A broken paste opener can still be followed by the entire paste.
    if let [b'2', b'0', b'0', end, ..] = body {
        return if *end == b'~' {
            Parsed::PasteStart(6)
        } else {
            Parsed::Done(Input::Lost, bytes.len())
        };
    }
    for (at, &byte) in body.iter().enumerate() {
        if at + 3 > SEQUENCE_MOST {
            return Parsed::Done(Input::Lost, bytes.len());
        }
        match byte {
            0x20..=0x3f => {}
            // A mouse report in the old form: three bytes follow, not keys.
            b'M' if at == 0 => {
                if body.iter().skip(1).take(3).any(|byte| *byte < 0x20) {
                    return Parsed::Done(Input::Lost, bytes.len());
                }
                return match body.len() {
                    4.. => Parsed::Done(Input::Unknown, 6),
                    _ if waited => Parsed::Done(Input::Lost, bytes.len()),
                    _ => Parsed::More,
                };
            }
            0x40..=0x7e => {
                let parameters = body.get(..at).unwrap_or_default();
                return Parsed::Done(csi_key(parameters, byte), at + 3);
            }
            // A sequence broken off: the byte that broke it is no key either.
            _ => return Parsed::Done(Input::Lost, bytes.len()),
        }
    }
    if waited || bytes.len() >= SEQUENCE_MOST {
        return Parsed::Done(Input::Lost, bytes.len());
    }
    Parsed::More
}

/// The key a control sequence names, from its parameters and final byte.
fn csi_key(parameters: &[u8], last: u8) -> Input {
    // Private replies and mouse reports are not keys.
    if parameters
        .first()
        .is_some_and(|first| matches!(first, b'<' | b'=' | b'>' | b'?'))
    {
        return Input::Unknown;
    }
    let Ok(text) = std::str::from_utf8(parameters) else {
        return Input::Unknown;
    };
    let mut fields = text.split(';');
    let number = match fields.next() {
        None | Some("") => 1,
        Some(field) => match field.parse::<u16>() {
            Ok(number) => number,
            Err(_) => return Input::Unknown,
        },
    };
    // A noncanonical paste opener, for example one with leading zeroes.
    if number == 200 {
        return Input::Lost;
    }
    let held = match fields.next() {
        None => Held::default(),
        Some(field) => match field.parse::<u16>() {
            Ok(parameter) => match Held::from_parameter(parameter) {
                Some(held) => held,
                None => return Input::Unknown,
            },
            Err(_) => return Input::Unknown,
        },
    };
    if fields.next().is_some() {
        return Input::Unknown;
    }
    let key = match (last, number) {
        (b'A', 1) => Key::Up,
        (b'B', 1) => Key::Down,
        (b'C', 1) => Key::Right,
        (b'D', 1) => Key::Left,
        (b'H', 1) => Key::Home,
        (b'F', 1) => Key::End,
        (b'Z', 1) => Key::BackTab,
        (b'P', 1) => Key::F(1),
        (b'Q', 1) => Key::F(2),
        (b'R', 1) => Key::F(3),
        (b'S', 1) => Key::F(4),
        (b'~', 1 | 7) => Key::Home,
        (b'~', 2) => Key::Insert,
        (b'~', 3) => Key::Delete,
        (b'~', 4 | 8) => Key::End,
        (b'~', 5) => Key::PageUp,
        (b'~', 6) => Key::PageDown,
        (b'~', 11..=15) => function(number - 10),
        (b'~', 17..=21) => function(number - 11),
        (b'~', 23 | 24) => function(number - 12),
        _ => return Input::Unknown,
    };
    Input::Key(key, held)
}

fn function(number: u16) -> Key {
    Key::F(u8::try_from(number).unwrap_or(0))
}

/// `ESC O` and one byte: the keys a terminal in application mode sends.
fn ss3(bytes: &[u8], waited: bool) -> Parsed {
    let key = match bytes.get(2) {
        None if waited => return Parsed::Done(Input::Lost, bytes.len()),
        None => return Parsed::More,
        Some(b'A') => Key::Up,
        Some(b'B') => Key::Down,
        Some(b'C') => Key::Right,
        Some(b'D') => Key::Left,
        Some(b'H') => Key::Home,
        Some(b'F') => Key::End,
        Some(b'P') => Key::F(1),
        Some(b'Q') => Key::F(2),
        Some(b'R') => Key::F(3),
        Some(b'S') => Key::F(4),
        Some(0x40..=0x7e) => return Parsed::Done(Input::Unknown, 3),
        Some(_) => return Parsed::Done(Input::Lost, bytes.len()),
    };
    Parsed::Done(Input::Key(key, Held::default()), 3)
}

/// Ctrl and a letter, as the decoder reads one.
#[cfg(test)]
pub(crate) const fn ctrl(c: char) -> Input {
    Input::Key(Key::Char(c), Held::CTRL)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key) -> Input {
        Input::Key(key, Held::default())
    }

    fn char_key(c: char) -> Input {
        key(Key::Char(c))
    }

    fn held(key: Key, shift: bool, alt: bool, ctrl: bool) -> Input {
        Input::Key(key, Held { shift, alt, ctrl })
    }

    fn decoder() -> Decoder {
        Decoder::new(ESC_WAIT, PASTE_MOST)
    }

    fn inputs(received: Vec<Received>) -> Vec<Input> {
        received.into_iter().map(|r| r.input).collect()
    }

    /// What `bytes` are read as in one read, then with input ended.
    fn whole(bytes: &[u8]) -> Vec<Input> {
        let mut decoder = decoder();
        let at = Instant::now();
        let mut read = decoder.feed(bytes, at);
        read.extend(decoder.closed(at));
        inputs(read)
    }

    /// Fixtures that read the same however they are split, and as one read.
    fn fixtures() -> Vec<(&'static [u8], Vec<Input>)> {
        vec![
            (b"a", vec![char_key('a')]),
            (
                "é漢😀".as_bytes(),
                vec![char_key('é'), char_key('漢'), char_key('😀')],
            ),
            (
                b"\r\n\t\x7f\x08",
                vec![
                    key(Key::Enter),
                    ctrl('j'),
                    key(Key::Tab),
                    key(Key::Backspace),
                    key(Key::Backspace),
                ],
            ),
            (
                b"\x03\x04\x1a\x00\x1c\x1f",
                vec![
                    ctrl('c'),
                    ctrl('d'),
                    ctrl('z'),
                    ctrl(' '),
                    ctrl('\\'),
                    ctrl('_'),
                ],
            ),
            (
                b"\x1b[A\x1b[B\x1b[C\x1b[D\x1b[H\x1b[F",
                vec![
                    key(Key::Up),
                    key(Key::Down),
                    key(Key::Right),
                    key(Key::Left),
                    key(Key::Home),
                    key(Key::End),
                ],
            ),
            (
                b"\x1bOA\x1bOP\x1b[Z",
                vec![key(Key::Up), key(Key::F(1)), key(Key::BackTab)],
            ),
            (
                b"\x1b[1;5A\x1b[1;2D\x1b[1;3C\x1b[3;8~",
                vec![
                    held(Key::Up, false, false, true),
                    held(Key::Left, true, false, false),
                    held(Key::Right, false, true, false),
                    held(Key::Delete, true, true, true),
                ],
            ),
            (
                b"\x1b[2~\x1b[5~\x1b[6~\x1b[15~\x1b[24~",
                vec![
                    key(Key::Insert),
                    key(Key::PageUp),
                    key(Key::PageDown),
                    key(Key::F(5)),
                    key(Key::F(12)),
                ],
            ),
            (
                b"\x1bx\x1b\r",
                vec![
                    held(Key::Char('x'), false, true, false),
                    held(Key::Enter, false, true, false),
                ],
            ),
            (
                b"\x1b[200~one\rtwo\r\nthree\x1b[201~z",
                vec![Input::Paste("one\ntwo\nthree".to_owned()), char_key('z')],
            ),
            // A paste is text: what it holds never becomes a key.
            (
                b"\x1b[200~\x03yes\r\x1b[A\x1b[201~",
                vec![Input::Paste("\x03yes\n\x1b[A".to_owned())],
            ),
            (b"\x1b[200~\x1b[201~", vec![Input::Paste(String::new())]),
            (
                b"\x1b[<0;3;4M\x1b[?1;2c\x1b[I\x1b[99~",
                vec![
                    Input::Unknown,
                    Input::Unknown,
                    Input::Unknown,
                    Input::Unknown,
                ],
            ),
            (b"\x1b[201~", vec![Input::Unknown]),
            (
                b"\xff\x80a",
                vec![Input::Invalid, Input::Invalid, char_key('a')],
            ),
            (
                b"\xe6\xbcx",
                vec![Input::Invalid, Input::Invalid, char_key('x')],
            ),
            // An old mouse report's three bytes are not keys, nor is a modifier unread.
            (
                b"\x1b[M !!\x1b[1;9A\x1b[1;0B\x1b[1;17C",
                vec![
                    Input::Unknown,
                    Input::Unknown,
                    Input::Unknown,
                    Input::Unknown,
                ],
            ),
            // Last: a sequence broken off is lost, and only Ctrl-C follows it.
            (b"\x1b[1\ryes\r\x03", vec![Input::Lost, ctrl('c')]),
        ]
    }

    #[test]
    fn every_fixture_reads_the_same_split_at_every_byte() {
        for (bytes, expected) in fixtures() {
            assert_eq!(whole(bytes), expected, "{bytes:?} in one read");
            for split in 0..=bytes.len() {
                let (before, after) = bytes.split_at(split);
                let mut decoder = decoder();
                let at = Instant::now();
                let mut read = decoder.feed(before, at);
                read.extend(decoder.feed(after, at));
                read.extend(decoder.closed(at));
                assert_eq!(inputs(read), expected, "{bytes:?} split at {split}");
            }
            let mut decoder = decoder();
            let at = Instant::now();
            let mut read = Vec::new();
            for byte in bytes {
                read.extend(decoder.feed(std::slice::from_ref(byte), at));
            }
            read.extend(decoder.closed(at));
            assert_eq!(inputs(read), expected, "{bytes:?} a byte at a time");
        }
    }

    #[test]
    fn every_fixture_reads_the_same_joined_in_one_read() {
        let (mut bytes, mut expected) = (Vec::new(), Vec::new());
        for (fixture, inputs) in fixtures() {
            bytes.extend_from_slice(fixture);
            expected.extend(inputs);
        }
        assert_eq!(whole(&bytes), expected);
    }

    #[test]
    fn a_lone_esc_waits_for_its_deadline_on_a_clock_of_the_tests_own() {
        let mut decoder = decoder();
        let start = Instant::now();
        assert!(decoder.feed(b"\x1b", start).is_empty());
        assert_eq!(decoder.deadline(), Some(start + ESC_WAIT));
        assert!(decoder.waited(start + ESC_WAIT / 2).is_empty());
        let read = decoder.waited(start + ESC_WAIT);
        assert_eq!(
            read,
            vec![Received {
                input: key(Key::Esc),
                at: start,
            }]
        );
        assert_eq!(decoder.deadline(), None);

        // The rest of a sequence before the deadline makes it one key.
        let later = start + ESC_WAIT * 3;
        assert!(decoder.feed(b"\x1b", later).is_empty());
        let read = decoder.feed(b"[A", later + ESC_WAIT / 2);
        assert_eq!(
            read,
            vec![Received {
                input: key(Key::Up),
                at: later,
            }]
        );
    }

    #[test]
    fn neither_silence_nor_an_interrupt_restores_lost_framing() {
        let mut decoder = decoder();
        let start = Instant::now();
        assert!(decoder.feed(b"\x1b[20", start).is_empty());
        let late = start + ESC_WAIT;
        assert_eq!(inputs(decoder.waited(late)), vec![Input::Lost]);
        assert_eq!(decoder.deadline(), None);
        assert!(decoder.feed(b"0~one\ryes\r\x1b[201~", late).is_empty());
        let later = late + Duration::from_secs(60);
        assert!(decoder.waited(later).is_empty());
        assert_eq!(
            inputs(decoder.feed(b"y\x03\r\x03yes\r", later)),
            vec![ctrl('c'), ctrl('c')]
        );
        assert!(decoder.paused(later).is_empty());
        assert!(decoder.feed(b"/keep 1\ryes\r", later).is_empty());
        assert!(decoder.closed(later).is_empty());
    }

    #[test]
    fn every_delayed_prefix_of_a_paste_or_arrow_blocks_its_tail() {
        let start = Instant::now();
        for sequence in [b"\x1b[200~".as_slice(), b"\x1bOA", b"\x1b[1;5A"] {
            for split in 1..sequence.len() {
                let (head, rest) = sequence.split_at(split);
                let tail = [rest, b"/keep 1\ryes\r\x1b[201~\x03"].concat();
                for advance in [false, true] {
                    let mut decoder = decoder();
                    assert!(decoder.feed(head, start).is_empty());
                    let mut got = Vec::new();
                    if advance {
                        got.extend(decoder.waited(start + ESC_WAIT));
                    }
                    let late = start + Duration::from_secs(10);
                    got.extend(decoder.feed(&tail, late));
                    let mut expected = Vec::new();
                    if split == 1 {
                        expected.push(Received {
                            input: key(Key::Esc),
                            at: start,
                        });
                    }
                    expected.push(Received {
                        input: Input::Lost,
                        at: start,
                    });
                    expected.push(Received {
                        input: ctrl('c'),
                        at: late,
                    });
                    assert_eq!(got, expected, "after {head:?}, advanced {advance}");
                    assert!(decoder.closed(late).is_empty());
                }
            }
        }
    }

    #[test]
    fn a_broken_sequence_cannot_hide_a_paste_opener() {
        for prefix in [b"\x1bO".as_slice(), b"\x1b[1;", b"\x1b[M", b"\x1b[M !"] {
            let bytes = [prefix, b"\x1b[200~yes\r\x1b[201~\x03"].concat();
            for split in 0..=bytes.len() {
                let (before, after) = bytes.split_at(split);
                let mut decoder = decoder();
                let now = Instant::now();
                let mut got = decoder.feed(before, now);
                got.extend(decoder.feed(after, now));
                assert_eq!(
                    inputs(got),
                    vec![Input::Lost, ctrl('c')],
                    "split at {split}"
                );
            }
        }
        for bytes in [
            b"\x1b[200yes\r\x1b[201~".as_slice(),
            b"\x1b[0200~yes\r\x1b[201~",
            b"\x9b200~yes\r\x9b201~",
            b"\x8fAyes\r",
        ] {
            assert_eq!(whole(bytes), vec![Input::Lost]);
        }
        assert_eq!(whole("ě".as_bytes()), vec![char_key('ě')]);
    }

    #[test]
    fn a_pause_can_hide_the_rest_of_a_late_opener() {
        let mut decoder = decoder();
        let start = Instant::now();
        let later = start + ESC_WAIT;
        assert!(decoder.feed(b"\x1b", start).is_empty());
        assert_eq!(inputs(decoder.waited(later)), vec![key(Key::Esc)]);
        assert_eq!(inputs(decoder.paused(later)), vec![Input::Lost]);
        assert_eq!(inputs(decoder.feed(b"yes\r\x03", later)), vec![ctrl('c')]);
    }

    #[test]
    fn a_pause_mid_input_loses_framing_even_if_the_paste_was_refused() {
        let at = Instant::now();
        let later = at + Duration::from_secs(30);
        for bytes in [
            b"\xe6\xbc".as_slice(),
            b"\x1b",
            b"\x1b[20",
            b"\x1b[200~",
            b"\x1b[200~half",
            b"\x1b[200~too large\x1b[20",
        ] {
            let mut decoder = Decoder::new(ESC_WAIT, 4);
            assert!(decoder.feed(bytes, at).is_empty());
            assert_eq!(
                decoder.paused(later),
                vec![Received {
                    input: Input::Lost,
                    at
                }]
            );
            assert!(!decoder.pasting());
            assert!(decoder.paused(later).is_empty());
            assert!(decoder.feed(b"yes\r\x1b[201~", later).is_empty());
            assert!(decoder.closed(later).is_empty());
        }
        let mut decoder = decoder();
        assert!(decoder.paused(later).is_empty());
        assert_eq!(inputs(decoder.feed(b"a", later)), vec![char_key('a')]);
    }

    // The bound holds for a sequence that ends, whole in one read or split.
    #[test]
    fn a_sequence_over_its_bound_is_lost_however_it_arrives() {
        let mut long = b"\x1b[".to_vec();
        long.extend(std::iter::repeat_n(b'0', SEQUENCE_MOST));
        long.extend_from_slice(b"1Ayes\r");
        assert_eq!(whole(&long), vec![Input::Lost]);
        for split in 0..=long.len() {
            let (before, after) = long.split_at(split);
            let mut decoder = decoder();
            let at = Instant::now();
            let mut read = decoder.feed(before, at);
            read.extend(decoder.feed(after, at));
            assert_eq!(inputs(read), vec![Input::Lost], "split at {split}");
        }
        // The longest sequence read is a key.
        let mut most = b"\x1b[".to_vec();
        most.extend(std::iter::repeat_n(b'0', SEQUENCE_MOST - 4));
        most.extend_from_slice(b"1A");
        assert_eq!(most.len(), SEQUENCE_MOST);
        assert_eq!(whole(&most), vec![key(Key::Up)]);
    }

    // A key after an Esc's deadline is its own, with or without a read between.
    #[test]
    fn an_esc_is_joined_only_by_what_arrives_before_its_deadline() {
        let start = Instant::now();
        let alt_q = held(Key::Char('q'), false, true, false);
        for (after, expected) in [
            (ESC_WAIT - Duration::from_millis(1), vec![alt_q]),
            (ESC_WAIT, vec![key(Key::Esc), char_key('q')]),
            (
                ESC_WAIT + Duration::from_millis(1),
                vec![key(Key::Esc), char_key('q')],
            ),
        ] {
            let mut decoder = decoder();
            assert!(decoder.feed(b"\x1b", start).is_empty());
            let read = decoder.feed(b"q", start + after);
            assert_eq!(read.first().map(|first| first.at), Some(start));
            assert_eq!(inputs(read), expected, "after {after:?}");
        }
    }

    #[test]
    fn an_old_mouse_report_cut_short_is_lost() {
        let mut decoder = decoder();
        let start = Instant::now();
        assert!(decoder.feed(b"\x1b[M !", start).is_empty());
        assert_eq!(inputs(decoder.waited(start + ESC_WAIT)), vec![Input::Lost]);
    }

    #[test]
    fn each_input_is_timed_by_its_first_byte() {
        let mut decoder = decoder();
        let first = Instant::now();
        let second = first + Duration::from_millis(5);
        assert!(decoder.feed(b"\xe6\xbc", first).is_empty());
        let read = decoder.feed(b"\xa2b\x1b[200~x", second);
        assert_eq!(
            read,
            vec![
                Received {
                    input: char_key('漢'),
                    at: first,
                },
                Received {
                    input: char_key('b'),
                    at: second,
                },
            ]
        );
        assert!(decoder.pasting());
        let third = second + Duration::from_millis(5);
        assert_eq!(
            decoder.feed(b"y\x1b[201~", third),
            vec![Received {
                input: Input::Paste("xy".to_owned()),
                at: second,
            }]
        );
    }

    #[test]
    fn a_key_split_across_a_focus_change_belongs_to_the_old_focus() {
        let mut decoder = decoder();
        let start = Instant::now();
        let changed = start + ESC_WAIT / 3;
        let after = start + ESC_WAIT / 2;
        assert!(decoder.feed(b"\x1b[1;", start).is_empty());
        let queued = decoder.feed(b"5A\r", after);
        let (old, new) = queued.into_iter().partition(|r| r.at < changed);
        assert_eq!(inputs(old), vec![held(Key::Up, false, false, true)]);
        assert_eq!(inputs(new), vec![key(Key::Enter)]);
    }

    #[test]
    fn the_key_after_a_delayed_paste_terminator_gets_its_own_time() {
        let at = Instant::now();
        let later = at + Duration::from_secs(10);
        for (limit, expected) in [(1, Input::Paste("x".to_owned())), (0, Input::PasteRefused)] {
            let mut decoder = Decoder::new(ESC_WAIT, limit);
            assert!(decoder.feed(b"\x1b[200~x\x1b[20", at).is_empty());
            assert!(decoder.waited(later).is_empty());
            assert_eq!(
                decoder.feed(b"1~\x1b[", later),
                vec![Received {
                    input: expected,
                    at
                }]
            );
            assert_eq!(decoder.deadline(), Some(later + ESC_WAIT));
            assert_eq!(
                decoder.feed(b"B", later + ESC_WAIT / 2),
                vec![Received {
                    input: key(Key::Down),
                    at: later
                }]
            );
        }
    }

    // An oversized paste is refused through its end marker, so its tail never sends.
    #[test]
    fn a_paste_over_its_limit_is_refused_through_its_end() {
        let mut decoder = Decoder::new(ESC_WAIT, 8);
        let at = Instant::now();
        assert!(decoder.feed(b"\x1b[200~12345", at).is_empty());
        assert!(decoder.feed(b"6789\ryes\r", at).is_empty());
        assert!(decoder.pasting());
        let read = decoder.feed(b"\x1b[20", at);
        assert!(read.is_empty());
        assert_eq!(
            inputs(decoder.feed(b"1~n", at)),
            vec![Input::PasteRefused, char_key('n'),]
        );

        let mut decoder = Decoder::new(ESC_WAIT, 8);
        assert_eq!(
            inputs(decoder.feed(b"\x1b[200~12345678\x1b[201~", at)),
            vec![Input::Paste("12345678".to_owned())]
        );
    }

    // Only its end marker ends a paste; input that ends first refuses it.
    #[test]
    fn a_paste_never_ended_is_refused_when_input_ends() {
        let mut decoder = decoder();
        let at = Instant::now();
        assert!(decoder.feed(b"\x1b[200~yes\r", at).is_empty());
        assert_eq!(decoder.deadline(), None);
        assert!(decoder.waited(at + ESC_WAIT * 10).is_empty());
        assert_eq!(inputs(decoder.closed(at)), vec![Input::PasteRefused]);
        assert!(!decoder.pasting());
    }

    #[test]
    fn a_character_cut_off_by_the_end_of_input_is_invalid() {
        let mut decoder = decoder();
        let at = Instant::now();
        assert!(decoder.feed(b"\xf0\x9f", at).is_empty());
        assert_eq!(decoder.deadline(), None);
        assert_eq!(inputs(decoder.closed(at)), vec![Input::Invalid]);
    }
}
