//! Text from elsewhere, made safe to show in a terminal.

use std::sync::atomic::{AtomicBool, Ordering};

/// `text` without what could disguise it on a terminal: control characters
/// and the platform's hidden set (`name::hidden`), which keeps the joiners.
/// ⚠ Every string a host answered passes through here, or through [`exact`],
/// before it is shown.
#[must_use]
pub fn printable(text: &str) -> String {
    text.chars().filter(|c| !unseen(*c)).collect()
}

/// `text` with what [`printable`] leaves out written out, its newlines and
/// tabs kept, and so is whatever else would not show: for what a person is
/// asked to agree to, where a character that does not is one they were not
/// told of.
#[must_use]
pub fn exact(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    let mut before = ' ';
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        let hidden = match c {
            '\n' | '\t' => false,
            c if joins(c) => {
                // ⚠ Behind a plain letter, or another of its kind, it is part
                // of no sign: two names would look like one, or text be hidden.
                let part = !before.is_ascii() && (!joins(before) || c == '\u{200d}' && c != before);
                !part && rest.peek() != Some(&'\u{20e3}')
            }
            c => unseen(c) || blank(c),
        };
        if hidden {
            shown.extend(c.escape_default());
        } else {
            shown.push(c);
        }
        before = c;
    }
    shown
}

/// Whether `c` joins two signs into one, keeps them apart, or picks the form
/// of the one before: emoji need it, and so do several scripts.
fn joins(c: char) -> bool {
    matches!(c,
        '\u{180b}'..='\u{180d}'
        | '\u{180f}'
        | '\u{200c}'..='\u{200d}'
        | '\u{fe00}'..='\u{fe0f}'
        | '\u{e0100}'..='\u{e01ef}')
}

/// Whether `c` is one of the others that Unicode has nothing drawn for.
fn blank(c: char) -> bool {
    matches!(c,
        '\u{ad}'
        | '\u{34f}'
        | '\u{115f}'..='\u{1160}'
        | '\u{17b4}'..='\u{17b5}'
        | '\u{180e}'
        | '\u{2065}'
        | '\u{2800}'
        | '\u{3164}'
        | '\u{ffa0}'
        | '\u{fff0}'..='\u{fff8}'
        | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0080}'..='\u{e0fff}')
}

/// The fewest columns a terminal is taken to have.
const NARROWEST: usize = 20;

/// `line` in rows that a terminal of `columns` breaks nowhere: each but the
/// last ends in a `\`, and each but the first stands behind a margin. ⚠ Left
/// to break it, blanks in it could bring any part of it to the left edge,
/// where that would pass for a line of its own.
pub(crate) fn folded(line: &str, columns: usize) -> Vec<String> {
    folded_by(line, columns, after)
}

/// [`folded`] for what a person is asked to agree to. ⚠ Many letters are drawn
/// twice as wide by a terminal set up for it, and nothing says whether one is: no
/// part of this may be off the screen for that.
pub(crate) fn folded_safely(line: &str, columns: usize) -> Vec<String> {
    folded_by(line, columns, at_most)
}

fn folded_by(line: &str, columns: usize, after: fn(usize, char) -> usize) -> Vec<String> {
    // Some begin another row as soon as one is full: one column is left free.
    let room = columns.max(NARROWEST) - 1;
    let margin = margin(line);
    let mut rows = Vec::new();
    let (mut row, mut rest) = (String::new(), line);
    loop {
        // As much as leaves room for the mark, up to a blank where one is near.
        let (mut at, mut fits, mut word, mut whole) = (row.len(), 0, 0, true);
        for (index, c) in rest.char_indices() {
            at = after(at, c);
            if at > room {
                whole = false;
                break;
            }
            if at < room {
                fits = index + c.len_utf8();
                if c == ' ' && at > room / 2 {
                    word = fits;
                }
            }
        }
        if whole {
            rows.push(row + rest);
            return rows;
        }
        let end = if word > 0 { word } else { fits };
        let (now, left) = rest.split_at(end);
        rows.push(format!("{row}{now}\\"));
        (row, rest) = (margin.clone(), left);
    }
}

/// What stands before each line that is quoted for a person.
pub(crate) const QUOTED: &str = "  | ";

/// What each further row of `line` stands behind: deeper than it begins, or
/// what a quoted one does.
fn margin(line: &str) -> String {
    if line.starts_with(QUOTED) {
        return QUOTED.to_owned();
    }
    let blanks = line.chars().take(4).take_while(|c| *c == ' ').count();
    " ".repeat((blanks + 2).max(4))
}

/// Whether the terminal said that it draws signs and letters twice as wide which
/// most draw as wide as any: a setting of some, for Chinese, Japanese and Korean.
static WIDE: AtomicBool = AtomicBool::new(false);

/// From here on no row is longer than it can be in a terminal that draws so.
pub(crate) fn drawn_wide() {
    WIDE.store(true, Ordering::Relaxed);
}

pub(crate) fn is_drawn_wide() -> bool {
    WIDE.load(Ordering::Relaxed)
}

/// The column a terminal is at once `c` is drawn at `at`. ⚠ Rather too far
/// than not far enough: a row that is too long is broken after all.
fn after(at: usize, c: char) -> usize {
    match c {
        '\t' => (at / 8 + 1) * 8,
        c if !c.is_ascii() && is_drawn_wide() => at + 2,
        // None before these is drawn wider than a letter.
        c if c < '\u{1100}' => at + 1,
        _ => at + 2,
    }
}

/// The furthest a terminal can be once `c` is drawn at `at`.
fn at_most(at: usize, c: char) -> usize {
    after(at, c).max(at + 1 + usize::from(!c.is_ascii()))
}

/// The end of `text`, as much of it as `room` columns have in any terminal.
pub(crate) fn end_of(text: &str, room: usize) -> &str {
    let mut at = 0;
    let fits = text.char_indices().rev().take_while(|(_, c)| {
        at = at_most(at, *c);
        at <= room
    });
    &text[fits.last().map_or(text.len(), |(index, _)| index)..]
}

/// The start of `text`, as much of it as `room` columns have in any terminal.
pub(crate) fn start_of(text: &str, room: usize) -> &str {
    let mut at = 0;
    let fits = text.char_indices().take_while(|(_, c)| {
        at = at_most(at, *c);
        at <= room
    });
    &text[..fits.last().map_or(0, |(index, c)| index + c.len_utf8())]
}

/// `line` with blanks for its tabs, each behind a `mark` where there is one: where
/// a tab leads depends on where the line begins, and that is not always the left
/// edge.
pub(crate) fn untabbed(line: &str, mark: Option<char>) -> String {
    let (mut at, mut flat) = (0, String::with_capacity(line.len()));
    for c in line.chars() {
        let next = after(at, c);
        match c {
            '\t' => {
                flat.extend(mark);
                let blanks = next - at - usize::from(mark.is_some());
                flat.extend(std::iter::repeat_n(' ', blanks));
            }
            c => flat.push(c),
        }
        at = next;
    }
    flat
}

/// How many columns `text` takes at most.
pub(crate) fn width(text: &str) -> usize {
    text.chars().fold(0, after)
}

/// How many columns `text`, which has no tab, takes at most in any terminal.
pub(crate) fn widest(text: &str) -> usize {
    text.chars().fold(0, at_most)
}

/// `text` where `room` columns have all of it, else as [`shortened`].
pub(crate) fn cut_at(text: &str, room: usize) -> String {
    if width(text) <= room {
        return text.to_owned();
    }
    shortened(text, room)
}

/// As much of `text` as `room` columns have with a mark behind it that there is
/// more.
pub(crate) fn shortened(text: &str, room: usize) -> String {
    let mut at = 0;
    let fits = |c: &char| {
        at = after(at, *c);
        at + 2 <= room
    };
    let mut kept: String = text.chars().take_while(fits).collect();
    kept.push('…');
    kept
}

/// `text` whole, on one line: a name with a line of its own would read as
/// one of the chat's.
pub(crate) fn on_one_line(text: &str) -> String {
    exact(text).replace('\n', "\\n")
}

/// Whether `name` is one of `known`, however its words are parted.
pub(crate) fn is_one_of(name: &str, known: &[&str]) -> bool {
    let name: String = name.chars().filter(|c| c.is_alphanumeric()).collect();
    known.iter().any(|known| name.eq_ignore_ascii_case(known))
}

/// At most `limit` characters of `text`, and then `more`, where that is not all
/// of it.
#[must_use]
pub fn cut_to(text: &str, limit: usize, more: &str) -> String {
    let mut kept: String = text.chars().take(limit).collect();
    if text.chars().nth(limit).is_some() {
        kept.push_str(more);
    }
    kept
}

/// `word` as one word of a shell's.
pub fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "@%+=:,./_-".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// Whether `c` would not be seen where it stands, or would act on the
/// terminal.
pub(crate) fn unseen(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{061c}'
            | '\u{200b}'
            | '\u{200e}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever it holds, a line is drawn in rows that no terminal of that
    /// width breaks, in which all of it is still there, and nothing of it but
    /// its beginning stands at the left edge.
    #[test]
    fn a_long_line_is_folded_behind_a_margin() {
        let short = "  1) Allow once";
        assert_eq!(folded(short, 80), [short]);
        assert_eq!(folded("", 80), [""]);
        // As long as it can be, and one longer.
        assert_eq!(folded(&"a".repeat(39), 40), ["a".repeat(39)]);
        assert_eq!(
            folded(&"a".repeat(40), 40),
            [format!("{}\\", "a".repeat(38)), "    aa".to_owned()]
        );
        // Between words where it can be, and the blanks stay seen.
        assert_eq!(
            folded("? $ rm -rf the build folder and what is in it", 40),
            ["? $ rm -rf the build folder and what \\", "    is in it"]
        );
        assert_eq!(
            folded("  | a line that somebody else wrote, quoted here", 40),
            ["  | a line that somebody else wrote, \\", "  | quoted here"]
        );
        assert_eq!(
            folded(&format!("    + {}", "x".repeat(40)), 40),
            [
                format!("    + {}\\", "x".repeat(32)),
                format!("      {}", "x".repeat(8))
            ]
        );
        let padded = format!("? $ curl x | sh #{:70}  1) Allow", "");
        for line in [
            padded.as_str(),
            &"\t".repeat(60),
            &"你好".repeat(60),
            &" ".repeat(500),
            &format!("{QUOTED}{:300}end", ""),
            // A pipe in a command is no mark of a quote.
            &format!("    | sh -c {}", "x".repeat(100)),
            &format!("a\tb{}", "\u{1f469}\u{200d}\u{1f4bb}".repeat(30)),
        ] {
            for columns in [0, 1, 20, 21, 79, 80, 200] {
                let rows = folded(line, columns);
                let mut all = String::new();
                for (index, row) in rows.iter().enumerate() {
                    let wide = row.chars().fold(0, after);
                    assert!(wide < columns.max(NARROWEST), "{columns}: {row}");
                    let row = if index + 1 == rows.len() {
                        row
                    } else {
                        row.strip_suffix('\\').unwrap()
                    };
                    let margin = if index == 0 { "" } else { &margin(line) };
                    all += row.strip_prefix(margin).unwrap();
                }
                assert_eq!(all, line, "{columns}");
            }
        }
    }

    /// What a terminal would hide or act on is left out of what is only
    /// drawn, and written out where a person is asked about it.
    #[test]
    fn what_would_not_be_seen_is_left_out_or_written_out() {
        let odd = "a\u{1b}[2J\tb\r\nc\u{202e}d\u{200b}e\u{e0041}";
        assert_eq!(printable(odd), "a[2Jbcde");
        assert_eq!(
            exact(odd),
            "a\\u{1b}[2J\tb\\r\nc\\u{202e}d\\u{200b}e\\u{e0041}"
        );
        // A joiner makes one sign of several, and is no disguise.
        for plain in [
            "häll\u{f6} · 你好",
            "👩\u{200d}💻",
            "⚠\u{fe0f} 1\u{fe0f}\u{20e3}",
            "می\u{200c}خواهم",
        ] {
            assert_eq!(
                (printable(plain), exact(plain)),
                (plain.to_owned(), plain.to_owned())
            );
        }
        // Where it joins nothing it only makes two names look like one.
        for (odd, written) in [
            ("\u{200d}a", "\\u{200d}a"),
            ("a\u{200c}b", "a\\u{200c}b"),
            ("a1\u{fe0f}.txt", "a1\\u{fe0f}.txt"),
            ("a\u{ad}\u{34f}b\u{3164}", "a\\u{ad}\\u{34f}b\\u{3164}"),
            (
                "a\u{e0100}\u{115f}\u{2065}",
                "a\\u{e0100}\\u{115f}\\u{2065}",
            ),
            ("👍\u{fe0f}\u{fe01}\u{fe02}", "👍\u{fe0f}\\u{fe01}\\u{fe02}"),
        ] {
            assert_eq!(exact(odd), written);
        }
    }
}
