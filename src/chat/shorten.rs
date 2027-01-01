//! A long message in short, for an agent that missed many: how it begins and
//! ends, and what in it reads as settled, corrected, ruled out or left open.

use super::notes::reason_label;
use crate::text::cut_to;

/// Maximum ranked lines for a regular summary and a compact excerpt.
const KEPT: usize = 16;
pub(super) const PASSAGES: usize = 3;
/// Maximum following lines per heading and characters per line.
const BLOCK: usize = 12;
const LINE: usize = 400;
/// A strong word outweighs any number of weaker ones.
const STRONG: usize = 3;

/// What stands where lines were left out.
const GAP: &str = "[…]";

/// Words that say a line settles, corrects or leaves open something, and those
/// that often do. ⚠ They are English: a message in another language keeps its
/// beginning and its end, and all of it is where the agent is told to read it.
const SAYS: &[&str] = &[
    "agree",
    "agreed",
    "assume",
    "assumption",
    "blocked",
    "blocker",
    "breaking",
    "choose",
    "chose",
    "chosen",
    "constraint",
    "constraints",
    "corrected",
    "correction",
    "decide",
    "decided",
    "decision",
    "decisions",
    "deprecated",
    "instead",
    "reject",
    "rejected",
    "remaining",
    "rename",
    "renamed",
    "requirement",
    "requirements",
    "ruled",
    "settled",
    "todo",
    "unchanged",
];
const MAY_SAY: &[&str] = &[
    "always",
    "because",
    "cannot",
    "don't",
    "final",
    "important",
    "keep",
    "must",
    "never",
    "not",
    "only",
    "order",
    "question",
    "rather",
    "should",
    "shouldn't",
    "todo",
    "warning",
    "will",
    "won't",
];

/// How much `line` reads as something the next agent has to know.
fn weight(line: &str) -> usize {
    let lowered = line.to_lowercase().replace('’', "'");
    let words = lowered.split(|c: char| !(c.is_alphanumeric() || c == '\''));
    let (mut strong, mut weak) = (0, 0);
    for word in words.filter(|word| !word.is_empty()) {
        strong += usize::from(SAYS.contains(&word));
        weak += usize::from(MAY_SAY.contains(&word));
    }
    strong * STRONG + weak.min(STRONG - 1)
}

/// `line`, no longer than one is kept.
fn cut(line: &str) -> String {
    cut_to(line, LINE, "…")
}

/// Highest weight first, then the later line, which may correct an earlier one.
/// Keep only the best few even when every line scores.
fn ranked(said: &str, minimum: usize, limit: usize) -> Vec<(usize, usize)> {
    let mut best = Vec::new();
    for (at, line) in said.lines().enumerate() {
        let score = weight(line);
        if score < minimum {
            continue;
        }
        let pair = (score, at);
        let place = best.partition_point(|other| *other > pair);
        if place < limit {
            best.insert(place, pair);
            best.truncate(limit);
        }
    }
    best
}

/// Whether `said` in short would lose words that settle something: lines past
/// those that are kept, or the rest of one that is cut.
pub(super) fn loses_words(said: &str) -> bool {
    // A word can lie across the cut.
    let rest = |line: &str| line.chars().skip(LINE - 20).collect::<String>();
    ranked(said, 1, KEPT + 1).len() > KEPT
        || said
            .lines()
            .any(|line| line.chars().count() > LINE && weight(&rest(line)) > 0)
}

/// The lines worth making room for across answers, by weight and position.
pub(super) fn strongest(said: &str) -> Vec<(usize, usize)> {
    ranked(said, STRONG, PASSAGES)
}

/// `said` in short, and how many of its lines that leaves out: none where it
/// is short already.
pub(super) fn shortened(said: &str) -> Option<(String, usize)> {
    selected(said, &ranked(said, 1, KEPT), true)
}

/// Just the selected passages, without the opening and closing lines.
pub(super) fn excerpt(said: &str, picked: &[(usize, usize)]) -> Option<(String, usize)> {
    selected(said, picked, false)
}

fn selected(said: &str, picked: &[(usize, usize)], ends: bool) -> Option<(String, usize)> {
    let lines: Vec<&str> = said.lines().collect();
    let full = |at: &usize| lines.get(*at).is_some_and(|line| !line.trim().is_empty());
    let mut kept = vec![false; lines.len()];
    if ends {
        let edges = [(0..lines.len()).find(full), (0..lines.len()).rfind(full)];
        for at in edges.into_iter().flatten() {
            kept[at] = true;
        }
    }
    for &(_, mut at) in picked {
        kept[at] = true;
        if let Some((label, _)) = lines.get(at + 1).and_then(|line| line.split_once(':')) {
            let label = label.trim().trim_matches(['*', '_']);
            if reason_label(label) {
                at += 1;
                kept[at] = true;
            }
        }
        // What it leads to is what it says.
        if lines[at]
            .trim_end()
            .trim_end_matches(['*', '_'])
            .ends_with(':')
        {
            let below = lines.iter().enumerate().skip(at + 1).take(BLOCK);
            let mut begun = false;
            for (next, line) in below {
                match line.trim().is_empty() {
                    true if begun => break,
                    true => {}
                    false => (begun, kept[next]) = (true, true),
                }
            }
        }
    }
    let left_out = (0..lines.len()).filter(|at| full(at) && !kept[*at]).count();
    let long = said.chars().count();
    let mut short = String::new();
    let mut gap = false;
    for (at, line) in lines.iter().enumerate() {
        if kept[at] {
            if std::mem::take(&mut gap) && !short.is_empty() {
                short.push_str(GAP);
                short.push('\n');
            }
            short.push_str(&cut(line));
            short.push('\n');
        } else {
            gap |= full(&at);
        }
    }
    (short.chars().count() < long).then_some((short, left_out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_gap_excerpt_must_save_space_even_with_gap_markers() {
        let said = "We agreed.\nx\nWe decided.";
        assert_eq!(excerpt(said, &strongest(said)), None);
    }

    #[test]
    fn a_long_gap_keeps_the_list_under_a_reason_heading() {
        let said = "Background.\nWe chose streaming.\nReason:\n- Limited RAM\n- Slow disks\n\nMore detail.";
        let (text, _) = excerpt(said, &strongest(said)).unwrap();
        assert_eq!(
            text,
            "We chose streaming.\nReason:\n- Limited RAM\n- Slow disks\n"
        );
    }
}
