//! Shared output rules keep untrusted text printable and credentials private.

/// What `Debug` shows in place of a secret.
pub(crate) const REDACTED: &str = "<redacted>";

/// `text` without what could disguise it on a terminal: control characters,
/// U+2028, U+2029 and the platform's hidden set (`name::hidden`), joiners kept.
/// ⚠ Every string a host answered passes through here before it is shown.
#[must_use]
pub fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c,
                    '\u{061c}'
                    | '\u{200b}'
                    | '\u{200e}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{2064}'
                    | '\u{2066}'..='\u{206f}'
                    | '\u{feff}'
                    | '\u{fff9}'..='\u{fffb}'
                    | '\u{e0000}'..='\u{e007f}')
        })
        .collect()
}

/// An error and its causes, as [`printable`] shows them.
pub(crate) fn printable_error(why: &anyhow::Error) -> String {
    printable(&format!("{why:#}"))
}

/// `text` on one printable line: a proxy's error page has many.
pub(crate) fn one_line(text: &str) -> String {
    printable(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// At most 60 characters of `line`, as a list shows it, with `…` where more
/// was left out.
pub(crate) fn clipped(line: &str) -> String {
    let mut shown: String = line.chars().take(60).collect();
    if line.chars().nth(60).is_some() {
        shown.push('…');
    }
    shown
}

/// What starts every CLI session's token, as the platform names it.
pub(crate) const CLI_TOKEN: &str = "tmc_";

/// Recognize Telmoni credentials even in a quoted URL or diagnostic.
pub(crate) fn has_token(text: &str) -> bool {
    text.contains(CLI_TOKEN)
        || text
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| word.starts_with("tm_"))
}
