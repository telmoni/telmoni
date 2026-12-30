//! A long message in short, for an agent that missed many: how it begins and
//! ends, and what in it reads as settled, corrected, ruled out or left open.

/// The most lines of one message that are kept, and of a list or a block that
/// one of them leads to; and the most of one line.
const KEPT: usize = 16;
const BLOCK: usize = 12;
const LINE: usize = 400;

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
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    let has = |of: &[&str]| words.iter().filter(|word| of.contains(word)).count();
    has(SAYS) * 3 + has(MAY_SAY).min(2)
}

/// `line`, no longer than one is kept.
fn cut(line: &str) -> String {
    let mut kept: String = line.chars().take(LINE).collect();
    if line.chars().nth(LINE).is_some() {
        kept.push('…');
    }
    kept
}

/// `said` in short, and how many of its lines that leaves out: none where it
/// is short already.
pub(super) fn shortened(said: &str) -> Option<(String, usize)> {
    let lines: Vec<&str> = said.lines().collect();
    let full = |at: &usize| lines.get(*at).is_some_and(|line| !line.trim().is_empty());
    let mut kept = vec![false; lines.len()];
    let ends = [(0..lines.len()).find(full), (0..lines.len()).rfind(full)];
    for at in ends.into_iter().flatten() {
        kept[at] = true;
    }
    let mut weighed: Vec<(usize, usize)> = (0..lines.len())
        .filter(full)
        .map(|at| (weight(lines[at]), at))
        .filter(|(weight, _)| *weight > 0)
        .collect();
    // The weightiest first, and of two alike the later, which may correct it.
    weighed.sort_by(|a, b| b.cmp(a));
    for (_, at) in weighed.into_iter().take(KEPT) {
        kept[at] = true;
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
            if std::mem::take(&mut gap) {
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

    /// A decision in the middle of a long answer is kept, with the list it
    /// leads to, and so are how the answer begins and ends.
    #[test]
    fn what_was_settled_in_the_middle_of_a_long_message_is_kept() {
        let filler = |from: usize| (from..from + 40).map(|n| format!("Detail {n} of the code.\n"));
        let said: String = ["I read the exporter.\n".to_owned()]
            .into_iter()
            .chain(filler(0))
            .chain(["We agreed on this order:\n\n1. id\n2. name\n3. total\n\n".to_owned()])
            .chain(filler(40))
            .chain(["I will not stream the rows.\n".to_owned()])
            .chain(filler(80))
            .chain(["That is all.\n\n".to_owned()])
            .collect();
        let (short, left_out) = shortened(&said).unwrap();
        assert_eq!(
            short,
            "I read the exporter.\n[…]\nWe agreed on this order:\n1. id\n2. name\n3. total\n[…]\n\
             I will not stream the rows.\n[…]\nThat is all.\n"
        );
        assert_eq!(left_out, 120);
    }

    /// Of many such lines the weightiest are kept, a later one before an
    /// earlier; a message that is short already is left whole.
    #[test]
    fn only_so_much_of_a_message_is_kept() {
        let said: String = (0..60)
            .map(|n| format!("It must hold, number {n}.\n"))
            .collect();
        let decided = format!("{said}We decided on 7.\n{said}");
        let (short, _) = shortened(&decided).unwrap();
        assert!(short.contains("We decided on 7."), "{short}");
        assert!(
            short.lines().filter(|line| *line != GAP).count() <= KEPT + 2,
            "{short}"
        );
        assert!(short.contains("number 59."), "{short}");
        assert_eq!(shortened("One line.\nAnother.\n"), None);
        assert_eq!(shortened(""), None);
        let long = "a".repeat(LINE * 2);
        assert_eq!(
            shortened(&long).unwrap().0,
            format!("{}…\n", "a".repeat(LINE))
        );
    }
}
