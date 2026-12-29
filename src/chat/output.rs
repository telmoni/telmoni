//! What a tool call printed: as its agent tells of it, and as it is drawn.

use serde_json::Value;

use super::screen::lines;
use crate::acp::text;

/// The most lines of what a call printed that are drawn.
const LIMIT: usize = 40;

/// What a call has printed, as far as its agent has told.
#[derive(Debug, Default)]
pub(super) struct Output {
    text: String,
    /// The lines that have ended in `text`, where that came piece by piece.
    ended: Option<usize>,
}

impl Output {
    /// Takes what `update` says of it, of a call that `runs` or is `done`: all
    /// of it, else the next piece. What a call says before says what it is for;
    /// one whose pieces come says all of it at the end, if ever.
    pub(super) fn hear(&mut self, update: &Value, runs: bool, done: bool) {
        let told = done || runs && self.ended.is_none();
        if let Some(text) = told.then(|| whole(update)).flatten() {
            *self = Self { text, ended: None };
        } else if let Some(piece) = piece(update) {
            if self.ended.is_none() {
                self.text.clear();
            }
            let ended = self.ended.get_or_insert(0);
            // Of a line that will not be drawn only the end is kept, to count
            // it by: what prints may go on for hours.
            for line in piece.split_inclusive('\n') {
                let ends = line.ends_with('\n');
                self.text.push_str(match (*ended < LIMIT, ends) {
                    (true, _) => line,
                    (false, true) => "\n",
                    (false, false) => " ",
                });
                *ended += usize::from(ends);
            }
        }
    }

    /// It as it is drawn below its call: no more than can be read by.
    pub(super) fn drawn(&self) -> Vec<String> {
        let printed = lines(&self.text);
        let more = printed.lines().count().saturating_sub(LIMIT);
        let more = (more > 0).then(|| format!("  ({more} more lines)"));
        let shown = printed.lines().take(LIMIT);
        shown.map(|line| format!("  {line}")).chain(more).collect()
    }
}

/// All that `update` says its call printed, however it says so: as text of
/// the call that stands in a fence, else as what it returned, as text or under
/// a name, else as any text of the call. ⚠ What it returned is what the model
/// is told, which may hold words that are for that alone.
fn whole(update: &Value) -> Option<String> {
    let parts = update.get("content").and_then(Value::as_array);
    let said: Vec<&str> = parts
        .into_iter()
        .flatten()
        .filter_map(|part| text(part.get("content")?, "text"))
        .collect();
    let joined = |said: Vec<&str>| (!said.is_empty()).then(|| said.join("\n"));
    let fenced: Option<Vec<&str>> = said.iter().map(|text| in_a_fence(text)).collect();
    let returned = update
        .get("rawOutput")
        .and_then(|output| output.as_str().or_else(|| text(output, "output")));
    fenced
        .and_then(joined)
        .or_else(|| returned.map(str::to_owned))
        .or_else(|| joined(said))
}

/// The next piece of what a call prints, where its agent tells of it as it
/// comes: the protocol has no way to, so some do it beside what that has.
fn piece(update: &Value) -> Option<&str> {
    let beside = update.get("_meta")?;
    ["terminal_output_delta", "terminal_output"]
        .iter()
        .find_map(|name| text(beside.get(name)?, "data"))
}

/// What stands in the fence of `text`, when that is one block of code.
fn in_a_fence(text: &str) -> Option<&str> {
    let opened = text.trim_start_matches('`');
    let fence = &text[..text.len() - opened.len()];
    let (_, rest) = opened.split_once('\n')?;
    let inside = rest.trim_end().strip_suffix(fence)?;
    let one = fence.len() >= 3
        && (inside.is_empty() || inside.ends_with('\n'))
        && !inside.lines().any(|line| line.starts_with(fence));
    one.then_some(inside)
}
