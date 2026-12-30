//! A file's change as the lines that left it and came to it.

use std::collections::HashMap;

use super::call::on_one_line;
use crate::acp::event::{FileChange, Operation};
use crate::text::exact;

/// The most lines that may differ on a side of a change and still be
/// compared line by line: the comparison's table is the two counts multiplied.
const DIFF_LIMIT: usize = 400;

/// A file change as lines: its path, then what left and what came. One too
/// long to compare is drawn as its two sizes, or `whole` as all that left
/// and then all that came.
pub(super) fn diff(change: &FileChange, whole: bool) -> Vec<String> {
    let path = on_one_line(change.path.as_deref().unwrap_or("a file"));
    let sides = sides(change);
    // A piece of a file often ends in the middle of a line: only where one
    // side does and the other does not is that a change.
    let [was, is] = sides.map(|side| side.ends_with('\n'));
    let open = was != is;
    // What follows the last line of both is the same: that line is whole.
    let end = |side: &str| {
        if open || was || side.is_empty() {
            ""
        } else {
            "\n"
        }
    };
    let [was, is] = sides.map(|side| format!("{side}{}", end(side)));
    let ended = |line: &str| ended(line, open);
    let (old, new) = (lines(&was), lines(&is));
    let mut drawn = vec![format!("± {path}")];
    drawn.extend(done(change));
    let (old, new) = between(&old, &new);
    if old.len() > DIFF_LIMIT || new.len() > DIFF_LIMIT {
        if whole {
            drawn.extend(old.iter().map(|line| format!("  - {}", ended(line))));
            drawn.extend(new.iter().map(|line| format!("  + {}", ended(line))));
        } else {
            drawn.push(format!("  ({} lines became {})", old.len(), new.len()));
        }
        return drawn;
    }
    // table[i][j]: the longest run of lines old[i..] and new[j..] share.
    let mut table = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            let shared = if old.get(i) == new.get(j) {
                cell(&table, i + 1, j + 1) + 1
            } else {
                cell(&table, i + 1, j).max(cell(&table, i, j + 1))
            };
            if let Some(slot) = table.get_mut(i).and_then(|row| row.get_mut(j)) {
                *slot = shared;
            }
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < new.len() {
        let (left, right) = (old.get(i), new.get(j));
        if left.is_some() && left == right {
            i += 1;
            j += 1;
        } else if let Some(right) = right
            && (left.is_none() || cell(&table, i, j + 1) > cell(&table, i + 1, j))
        {
            drawn.push(format!("  + {}", ended(right)));
            j += 1;
        } else if let Some(left) = left {
            drawn.push(format!("  - {}", ended(left)));
            i += 1;
        }
    }
    drawn
}

/// Whether `said` is a piece of one side of `change`, to a file, that holds
/// all of what the change took from there or put there: that is drawn.
pub(super) fn repeats(change: &FileChange, said: &str) -> bool {
    let said = format!("{}\n", said.strip_suffix('\n').unwrap_or(said));
    let (said, [was, is]) = (lines(&said), sides(change).map(lines));
    let (left, came) = between(&was, &is);
    let holds = |all: &[&str], part: &[&str]| {
        !part.is_empty() && all.windows(part.len()).any(|some| some == part)
    };
    [(&was, left), (&is, came)]
        .iter()
        .any(|(side, changed)| holds(&said, changed) && holds(side, &said))
}

/// The text of a file, or of a piece of it, before `change` and after.
fn sides(change: &FileChange) -> [&str; 2] {
    [&change.old_text, &change.new_text].map(|side| side.as_deref().unwrap_or_default())
}

fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// `old` and `new` without what they have in common at either end, which in a
/// long file is nothing to compare.
fn between<'l, 't>(old: &'l [&'t str], new: &'l [&'t str]) -> (&'l [&'t str], &'l [&'t str]) {
    let kept = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let (old, new) = (old.split_at(kept).1, new.split_at(kept).1);
    let ends = old.iter().rev().zip(new.iter().rev());
    let kept = ends.take_while(|(a, b)| a == b).count();
    (
        old.split_at(old.len() - kept).0,
        new.split_at(new.len() - kept).0,
    )
}

/// What a change does to its file beside its text, where a v2 agent says, and
/// that it gave none of that, where nothing else says what is done.
fn done(change: &FileChange) -> Vec<String> {
    let how = match &change.operation {
        None | Some(Operation::Add | Operation::Modify) => None,
        Some(Operation::Delete) => Some("deleted".to_owned()),
        Some(Operation::Move) => Some("moved".to_owned()),
        Some(Operation::Copy) => Some("copied".to_owned()),
        Some(Operation::Other(other)) => Some(format!("\"{}\"", on_one_line(other))),
    };
    let told = how.as_ref().is_some_and(|how| !how.starts_with('"'));
    let from = change.old_path.as_deref();
    let from = from.map(|path| format!(" from {}", on_one_line(path)));
    let how = how.map(|how| format!("  ({how}{})", from.unwrap_or_default()));
    let given = change.old_text.is_some() || change.new_text.is_some();
    let not_given = (!given && !told).then(|| "  (its text was not given)".to_owned());
    how.into_iter().chain(not_given).collect()
}

/// Those of `now`, a call's changes as it last said them, that are yet to be
/// drawn, `drawn` being on the screen. An agent can say a change as it asks
/// for it, and then in other pieces as it was made, or with other blanks. ⚠
/// Where not all that was drawn of a file was made, all that was is drawn.
pub(super) fn undrawn<'a>(
    drawn: &[FileChange],
    now: impl Iterator<Item = &'a FileChange> + Clone,
) -> Vec<&'a FileChange> {
    // How often each file's lines, blanks aside, left it or came to it.
    let count = |change: &FileChange, all: &mut HashMap<(String, String), usize>| {
        let path = change.path.as_deref().unwrap_or_default();
        for line in diff(change, false).iter().skip(1) {
            let line = line.split_whitespace().collect();
            *all.entry((path.to_owned(), line)).or_default() += 1;
        }
    };
    let (mut left, mut made) = (HashMap::new(), HashMap::new());
    drawn.iter().for_each(|change| count(change, &mut left));
    now.clone().for_each(|change| count(change, &mut made));
    let of = |change: &FileChange| change.path.clone().unwrap_or_default();
    let known = |path: &String| drawn.iter().any(|change| of(change) == *path);
    let as_drawn = |path: &String| {
        let mut lines = left.iter().filter(|((of, _), _)| of == path);
        lines.all(|(line, times)| made.get(line).is_some_and(|made| made >= times))
    };
    let kept: Vec<bool> = now
        .clone()
        .map(|change| known(&of(change)) && as_drawn(&of(change)))
        .collect();
    let mut rest = Vec::new();
    for (change, kept) in now.zip(kept) {
        let mut lines = HashMap::new();
        count(change, &mut lines);
        let there = |(line, times)| left.get(line).is_some_and(|left| left >= times);
        if kept && lines.iter().all(there) {
            for (line, times) in &lines {
                if let Some(left) = left.get_mut(line) {
                    *left -= times;
                }
            }
        } else if !drawn.contains(change) {
            rest.push(change);
        }
    }
    rest
}

/// `line` of a file as a change draws it: how it ends is said where that
/// may be all that changed, a missing newline only where it was `open`ed or
/// closed by the change.
fn ended(line: &str, open: bool) -> String {
    let Some(whole) = line.strip_suffix('\n') else {
        let how = if open { " (no newline at the end)" } else { "" };
        return format!("{}{how}", exact(line));
    };
    match whole.strip_suffix('\r') {
        Some(whole) => format!("{}^M", exact(whole)),
        None => exact(whole),
    }
}

fn cell(table: &[Vec<usize>], i: usize, j: usize) -> usize {
    table
        .get(i)
        .and_then(|row| row.get(j))
        .copied()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn change(said: &Value) -> FileChange {
        FileChange::read(said)
    }

    /// A change is drawn as the lines that left and came, in order, and one
    /// too long to compare as its two sizes.
    #[test]
    fn a_change_is_drawn_line_by_line() {
        let part = change(&json!({ "type": "diff", "path": "src/a.rs",
            "oldText": "one\ntwo\nthree\n", "newText": "one\n2\nthree\nfour\n" }));
        assert_eq!(
            diff(&part, false),
            ["± src/a.rs", "  - two", "  + 2", "  + four"]
        );
        let created = change(
            &json!({ "type": "diff", "path": "new.txt", "oldText": null, "newText": "hi\n" }),
        );
        assert_eq!(diff(&created, false), ["± new.txt", "  + hi"]);
        let long = "x\n".repeat(DIFF_LIMIT + 1);
        let big = json!({ "type": "diff", "path": "big", "oldText": long, "newText": "" });
        let big = change(&big);
        assert_eq!(diff(&big, false), ["± big", "  (401 lines became 0)"]);
        // What is asked about is never cut short.
        let all = diff(&big, true);
        assert_eq!(all.len(), 1 + DIFF_LIMIT + 1);
        assert!(all.iter().skip(1).all(|line| line == "  - x"));
    }

    /// A text says no more than a change where it is lines of it, and all that
    /// changed on a side of it is among them.
    #[test]
    fn what_repeats_a_change_holds_all_that_changed() {
        let edited = change(&json!({ "path": "/a", "oldText": "a\nb\nc\nd\n",
            "newText": "a\nB\n\nc\nd\n" }));
        for said in ["b", "b\n", "a\nb\nc", "B\n\n", "a\nB\n\nc\n"] {
            assert!(repeats(&edited, said), "{said:?}");
        }
        for said in [
            "",
            "a",
            "c\nd",
            "B",
            "B\n",
            "b\nB",
            "b\nc\nd\ne",
            "a\nb\nc\nd2",
        ] {
            assert!(!repeats(&edited, said), "{said:?}");
        }
        // Nothing left: what stood around what came is not a text of the change.
        let added = json!({ "path": "/a", "oldText": "a\nb\n", "newText": "a\n\nb\n" });
        let added = change(&added);
        for said in ["a", "b", "a\nb"] {
            assert!(!repeats(&added, said), "{said:?}");
        }
        assert!(repeats(&added, "a\n\nb"));
    }

    /// A long file is drawn by the few lines of it that changed, wherever
    /// in it they stand.
    #[test]
    fn a_long_file_is_drawn_by_what_changed_in_it() {
        let lines = |changed: &str| {
            let line = |n: usize| match n {
                700 => changed.to_owned(),
                n => format!("{n}\n"),
            };
            (1..=1000).map(line).collect::<String>()
        };
        let part = json!({ "path": "big", "oldText": lines("old\n"), "newText": lines("a\nb\n") });
        let part = change(&part);
        for whole in [false, true] {
            assert_eq!(diff(&part, whole), ["± big", "  - old", "  + a", "  + b"]);
        }
    }
}
