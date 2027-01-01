//! How the screen looks: what each kind of text is drawn as, and the rows that
//! is put in. ⚠ Only the colours a terminal has by name are used, and none
//! behind the text: what they are is the person's own choice. Nothing is told by
//! colour alone.

use std::fmt;

use crate::text::{shortened, width};

/// What a line is, which says how it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    /// This program's own word. ⚠ What an agent says is never drawn so,
    /// whatever it looks like.
    Own,
    /// The same, of what can destroy work.
    Warns,
    /// A line of a change to a file.
    Change,
    Plain,
    /// What cannot be used.
    Dim,
}

impl Tone {
    /// How `line`, which is this, is drawn on the screen.
    pub(crate) fn paint(self, line: &str) -> Paint {
        match self {
            Self::Own => Paint::BOLD,
            Self::Warns => Paint::WARNS,
            Self::Plain => Paint::PLAIN,
            Self::Dim => Paint::DIM,
            Self::Change => match line.trim_start().chars().next() {
                Some('+') => Paint::ADDED,
                Some('-') => Paint::REMOVED,
                Some('±') => Paint::BOLD,
                _ => Paint::PLAIN,
            },
        }
    }
}

/// How a piece of a row is drawn where the terminal takes colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Paint {
    /// One of the terminal's own colours, by the number that picks it.
    colour: Option<u8>,
    bold: bool,
    dim: bool,
}

/// The colours that agents are told apart by. Red, green and yellow are left to
/// what fails, what is added and what has to be read.
const AGENTS: [u8; 6] = [36, 35, 94, 96, 95, 34];

/// The colours of an agent's modes, in the order it offers them.
const MODES: [u8; 6] = [32, 33, 35, 36, 94, 95];

impl Paint {
    pub(crate) const PLAIN: Self = Self::of(None);
    pub(crate) const BOLD: Self = Self::PLAIN.bold();
    pub(crate) const DIM: Self = Self {
        dim: true,
        ..Self::PLAIN
    };
    pub(crate) const WARNS: Self = Self::of(Some(33)).bold();
    pub(crate) const ADDED: Self = Self::of(Some(32));
    pub(crate) const REMOVED: Self = Self::of(Some(31));

    const fn of(colour: Option<u8>) -> Self {
        Self {
            colour,
            bold: false,
            dim: false,
        }
    }

    pub(crate) const fn bold(self) -> Self {
        Self { bold: true, ..self }
    }

    /// The colour of the agent in `place` among those of the chat.
    pub(crate) fn agent(place: usize) -> Self {
        Self::of(Some(AGENTS[place % AGENTS.len()]))
    }

    /// The colour of the mode in `place` among those its agent offers; of one that
    /// it does not, none.
    pub(crate) fn mode(place: Option<usize>) -> Self {
        Self::of(place.map(|place| MODES[place % MODES.len()]))
    }

    /// What has the terminal draw so.
    fn codes(self) -> String {
        let colour = self.colour.map(|colour| colour.to_string());
        let on = |on: bool, code: &str| on.then(|| code.to_owned());
        let all = [on(self.bold, "1"), on(self.dim, "2"), colour];
        all.into_iter().flatten().collect::<Vec<_>>().join(";")
    }
}

/// A row of the screen, each piece of it drawn its own way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pieces: Vec<(Paint, String)>,
    /// How many pieces stand before the cursor, in the row that is typed in.
    typed: Option<usize>,
}

impl Row {
    pub(crate) fn of(paint: Paint, text: impl Into<String>) -> Self {
        Self::default().with(paint, text)
    }

    pub(crate) fn with(mut self, paint: Paint, text: impl Into<String>) -> Self {
        let text = text.into();
        if !text.is_empty() {
            self.pieces.push((paint, text));
        }
        self
    }

    /// This row, `other` behind it.
    pub(crate) fn and(mut self, other: Self) -> Self {
        self.pieces.extend(other.pieces);
        self
    }

    /// The row that is typed in, the cursor behind what it has.
    pub(crate) fn typed(mut self) -> Self {
        self.typed = Some(self.pieces.len());
        self
    }

    /// How many columns it takes at most.
    pub(crate) fn width(&self) -> usize {
        width(&self.to_string())
    }

    /// As much of it as `room` columns have, its end marked where that is not
    /// all.
    pub(crate) fn cut(self, room: usize) -> Self {
        if self.width() <= room {
            return self;
        }
        let mut cut = Self::default();
        for (paint, text) in self.pieces {
            let left = room.saturating_sub(cut.width());
            if width(&text) + 2 <= left {
                cut = cut.with(paint, text);
            } else {
                return cut.with(paint, shortened(&text, left));
            }
        }
        cut
    }

    /// Whether the cursor belongs in it.
    #[must_use]
    pub fn is_typed(&self) -> bool {
        self.typed.is_some()
    }

    /// The row as a terminal draws it, in `colour` or with its text alone. The
    /// place of the cursor is kept by the terminal itself, as it alone knows how
    /// wide each character came out.
    #[must_use]
    pub fn drawn(&self, colour: bool) -> String {
        let piece = |(paint, text): &(Paint, String)| match paint.codes() {
            codes if codes.is_empty() || !colour => text.clone(),
            codes => format!("\u{1b}[{codes}m{text}\u{1b}[0m"),
        };
        let mut drawn: Vec<String> = self.pieces.iter().map(piece).collect();
        if let Some(at) = self.typed {
            drawn.insert(at, "\u{1b}7".to_owned());
        }
        drawn.concat()
    }
}

/// Its text alone.
impl fmt::Display for Row {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.pieces
            .iter()
            .try_for_each(|(_, text)| f.write_str(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever is drawn, it is in the terminal's own colours: none is mixed
    /// here, and none is put behind the text.
    #[test]
    fn only_the_terminals_own_colours_are_used() {
        let tones = [Tone::Own, Tone::Warns, Tone::Change, Tone::Plain, Tone::Dim];
        let lines = ["± a", "  + b", "  - c", "  (d)", ""];
        let tones = tones
            .iter()
            .flat_map(|tone| lines.map(|line| tone.paint(line)));
        let places = (0..20).flat_map(|at| [Paint::agent(at), Paint::mode(Some(at))]);
        for paint in tones.chain(places).flat_map(|paint| [paint, paint.bold()]) {
            for code in paint.codes().split(';').filter(|code| !code.is_empty()) {
                let code: u8 = code.parse().unwrap();
                assert!(matches!(code, 1 | 2 | 30..=37 | 90..=97), "{code}");
            }
        }
        let row = Row::of(Paint::PLAIN, "as it is").with(Paint::WARNS, "⚠");
        assert_eq!(row.drawn(true), "as it is\u{1b}[1;33m⚠\u{1b}[0m");
        assert_eq!(row.drawn(false), "as it is⚠");
    }

    /// A row is cut where there is no room for more, and says so.
    #[test]
    fn a_row_takes_no_more_than_the_room_there_is() {
        let row = || Row::of(Paint::BOLD, "Claude").with(Paint::PLAIN, " · 你好 Opus");
        assert_eq!(row().cut(40), row());
        for room in 1..20 {
            let cut = row().cut(room);
            assert!(cut.width() <= room.max(2), "{room}: {cut}");
            assert!(room >= row().width() || cut.to_string().ends_with('…'));
        }
    }
}
