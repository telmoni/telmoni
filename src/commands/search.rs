//! `telmoni search`: finds what was said in the chats held on this computer.

use anyhow::{Result, bail};

use telmoni::chat::{Said, now, record_rows, said};
use telmoni::text::printable;

use super::chat::{Held, ago, each_chat};
use super::tell;
use crate::settings;

/// The most messages shown of one chat.
const SHOWN: usize = 5;

/// How many characters of a message are shown, and how many of them before
/// what was looked for.
const ACROSS: usize = 100;
const BEFORE: usize = 40;

/// Executes `telmoni search <WORDS>`: lists the messages that hold every one of
/// `words`, by chat, newest first.
pub fn execute(words: &[String]) -> Result<()> {
    let words: Vec<String> = words.iter().map(|word| folded(&on_a_line(word))).collect();
    if words.iter().any(String::is_empty) {
        bail!("say what to look for: telmoni search <WORDS>");
    }
    let dir = settings::directory()?.join("chats");
    let (mut unread, mut found) = (0, Vec::new());
    for (id, read) in each_chat(&dir) {
        let rows = read.ok().map(|read| record_rows(&read).rows);
        let Some((held, rows)) = rows.and_then(|rows| Some((Held::of(&id, &rows)?, rows))) else {
            unread += 1;
            continue;
        };
        let hits = said(&rows).into_iter().filter_map(|one| hit(&one, &words));
        let hits: Vec<String> = hits.collect();
        if !hits.is_empty() {
            found.push((held, hits));
        }
    }
    found.sort_by(|(a, _), (b, _)| Held::newest_first(a, b));
    tell(match found.len() {
        0 => "No chat on this computer says that".to_owned(),
        1 => "1 chat says that".to_owned(),
        n => format!("{n} chats say that, newest first"),
    })?;
    let at = now();
    for (held, hits) in &found {
        let folder = held.cwd.as_deref().map(|cwd| cwd.to_string_lossy());
        tell(format_args!(
            "  {}  {}  {}  {}",
            held.id,
            ago(at.saturating_sub(held.started)),
            held.agents.join(", "),
            printable(&folder.unwrap_or_default())
        ))?;
        for line in hits.iter().take(SHOWN) {
            tell(format_args!("    {line}"))?;
        }
        if let Some(more) = hits.len().checked_sub(SHOWN).filter(|more| *more > 0) {
            tell(format_args!("    and {more} more"))?;
        }
    }
    if !found.is_empty() {
        tell(format_args!(
            "telmoni resume <CHAT>, run in its folder, reopens one; /thread <number> there shows \
             a message whole"
        ))?;
    }
    if unread > 0 {
        super::warn(format_args!(
            "{unread} of the chats could not be read, and may say it too"
        ));
    }
    Ok(())
}

/// `one` as it is listed, where it holds every one of `words`.
fn hit(one: &Said, words: &[String]) -> Option<String> {
    let text = on_a_line(&one.text);
    let held = folded(&text);
    if !words.iter().all(|word| held.contains(word.as_str())) {
        return None;
    }
    let first = words.iter().filter_map(|word| held.find(word.as_str()));
    let at = held[..first.min()?].chars().count();
    let who = printable(&one.who);
    Some(format!("#{} {who}: {}", one.number, around(&text, at)))
}

/// `text` on one line, printable.
fn on_a_line(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    printable(&words.join(" "))
}

/// `text` as it is compared: ⚠ as many characters as it has, so that a place in
/// one is a place in the other.
fn folded(text: &str) -> String {
    let small = |c: char| c.to_lowercase().next().unwrap_or(c);
    text.chars().map(small).collect()
}

/// What `text` says around the character `at`.
fn around(text: &str, at: usize) -> String {
    let from = at.saturating_sub(BEFORE);
    let shown: String = text.chars().skip(from).take(ACROSS).collect();
    let cut = |is: bool| if is { "…" } else { "" };
    let more = text.chars().nth(from + ACROSS).is_some();
    format!("{}{}{}", cut(from > 0), shown.trim(), cut(more))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(text: &str, words: &[&str]) -> Option<String> {
        let one = Said {
            number: 3,
            who: "Fake".to_owned(),
            text: text.to_owned(),
        };
        let words: Vec<String> = words.iter().map(|word| folded(&on_a_line(word))).collect();
        hit(&one, &words)
    }

    /// A message is found by all the words together, in any case and across its
    /// lines, and shown from a little before the first.
    #[test]
    fn a_message_is_found_by_every_word_and_shown_around_the_first() {
        let says = "The column\norder is id,\tthen NAME.";
        let whole = Some("#3 Fake: The column order is id, then NAME.".to_owned());
        assert_eq!(listed(says, &["name", "COLUMN order"]), whole);
        assert_eq!(listed(says, &["name", "date"]), None);
        assert_eq!(listed(says, &["order column"]), None);
        // Letters that take more room in small ones move nothing.
        let long = format!("{}needle{}", "İ".repeat(200), "ß".repeat(200));
        let around = format!("#3 Fake: …{}needle{}…", "İ".repeat(40), "ß".repeat(54));
        assert_eq!(listed(&long, &["NEEDLE"]), Some(around));
        // Nothing in it reaches the terminal that would not be seen.
        assert_eq!(
            listed("a \u{1b}[2J\u{202e}needle", &["needle"]),
            Some("#3 Fake: a [2Jneedle".to_owned())
        );
    }
}
