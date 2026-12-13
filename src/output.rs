//! Shared output rules keep untrusted text printable and credentials private.

use std::time::Duration;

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

/// `text` made printable a line at a time, its newlines and tabs kept.
pub(crate) fn lines(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            line.split('\t')
                .map(printable)
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The first line of `text`, made printable.
pub(crate) fn first_line(text: &str) -> String {
    printable(text.lines().next().unwrap_or_default())
}

/// A line of quoted text, as a list shows it.
pub(crate) fn quoted_line(line: &str) -> String {
    format!("  | {}", printable(line))
}

/// `text` as the quoted lines of a list.
pub(crate) fn quote(lines: &mut Vec<(String, bool)>, text: &str) {
    lines.extend(text.lines().map(|line| (quoted_line(line), false)));
}

/// `count` of `what`, in words.
pub(crate) fn some(count: usize, what: &str) -> String {
    match count {
        1 => format!("1 {what}"),
        _ => format!("{count} {what}s"),
    }
}

pub(crate) fn numbers(ids: &[usize]) -> String {
    let named: Vec<String> = ids.iter().map(|id| format!("#{id}")).collect();
    match named.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// A count of tokens in a few characters: 999, 17.2k, 1.3M.
pub(crate) fn count(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..999_950 => {
            let tenths = (tokens + 50) / 100;
            format!("{}.{}k", tenths / 10, tenths % 10)
        }
        _ => {
            let tenths = tokens.saturating_add(50_000) / 100_000;
            format!("{}.{}M", tenths / 10, tenths % 10)
        }
    }
}

/// How long ago, in its largest unit.
pub(crate) fn ago(seconds: u64) -> String {
    match seconds {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{}m ago", seconds / 60),
        3_600..86_400 => format!("{}h ago", seconds / 3_600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

/// How long something took, as a person reads it: 45s, 3m 05s, 1h 02m.
pub(crate) fn spent(took: Duration) -> String {
    let seconds = took.as_secs();
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3_600, seconds % 3_600 / 60),
    }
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

/// A possible credential must stay out of diagnostics and saved memories.
pub(crate) fn secret_like(fact: &str) -> Option<&'static str> {
    if has_token(fact) {
        return Some("a Telmoni token");
    }
    if fact.contains("-----BEGIN") {
        return Some("a private key");
    }
    let words = fact.split(|c: char| {
        c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '<' | '>')
    });
    for word in words {
        let word = word.trim_end_matches(['.', ':', '!', '?']);
        let begins = |prefix: &&str| {
            word.strip_prefix(*prefix)
                .is_some_and(|rest| rest.len() >= 12)
        };
        if KEYS.iter().any(begins) {
            return Some("an API key or a token, by how it begins");
        }
        if word.starts_with("eyJ") && word.matches('.').count() == 2 && word.len() >= 30 {
            return Some("a signed token");
        }
        // The word whole, and what it sets: a key's padding ends in `=`.
        let set = word.split_once(['=', ':']).map(|(_, value)| value);
        if [Some(word), set].into_iter().flatten().any(random) {
            return Some("a long run of letters and digits, as keys and tokens are");
        }
    }
    let lower = fact.to_lowercase();
    for name in NAMES {
        let mut from = 0;
        while let Some(at) = lower.get(from..).and_then(|rest| rest.find(name)) {
            let after = from + at + name.len();
            let rest = lower.get(after..).unwrap_or_default();
            let rest = rest.trim_start_matches([' ', '"', '\'']);
            let set = rest.strip_prefix('=').map(|value| (value, true));
            if let Some((value, assigned)) =
                set.or(rest.strip_prefix(':').map(|value| (value, false)))
            {
                let value = value.trim_start_matches([' ', '"', '\'']);
                let value = value.split_whitespace().next().unwrap_or_default();
                let value = value.trim_end_matches(['.', ',', ';', '!', '?', ')']);
                // `${TOKEN}`, `<password>` and `****` stand for one: none is set.
                let standing = value.starts_with(['$', '<', '{', '[', '%', '*']);
                // After a colon, a word of letters alone is the prose going on.
                let worded = !assigned && value.chars().all(char::is_alphabetic);
                if value.len() >= 6 && !standing && !worded {
                    return Some("a password or a key set to a value");
                }
            }
            from = after;
        }
    }
    None
}

/// Whether `word` reads as random, as keys and tokens do: 32 characters or
/// more of hexadecimal digits, or of those keys are written in with digits
/// and letters of both cases. A path or a name is mostly in one case.
fn random(word: &str) -> bool {
    let has = |what: fn(&char) -> bool| word.chars().any(|c| what(&c));
    let hex = word.split(|c: char| !c.is_ascii_hexdigit()).any(|run| {
        run.len() >= 32
            && run.chars().any(|c| c.is_ascii_alphabetic())
            && run.chars().any(|c| c.is_ascii_digit())
    });
    let keyed = word.chars().count() >= 32
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '/' | '='))
        && has(char::is_ascii_digit)
        && has(char::is_ascii_lowercase)
        && has(char::is_ascii_uppercase);
    hex || keyed
}

/// How the keys and tokens of well-known services begin.
const KEYS: &[&str] = &[
    "sk-",
    "sk_live_",
    "sk_test_",
    "rk_live_",
    "pk_live_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxa-",
    "xoxb-",
    "xoxp-",
    "xoxr-",
    "xoxs-",
    "AKIA",
    "ASIA",
    "AIza",
    "ya29.",
    "hf_",
    "npm_",
    "pypi-",
];

/// Names a secret is set under.
const NAMES: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "api-key",
    "apikey",
    "access_key",
    "private_key",
    "client_secret",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_in_their_two_largest_units() {
        assert_eq!(spent(Duration::from_secs(45)), "45s");
        assert_eq!(spent(Duration::from_secs(185)), "3m 05s");
        assert_eq!(spent(Duration::from_secs(3_725)), "1h 02m");
        assert_eq!(spent(Duration::ZERO), "0s");
    }

    /// Runs and memories are listed by number in one style.
    #[test]
    fn lists_use_the_same_numbering_for_runs_and_memories() {
        assert_eq!(numbers(&[3]), "#3");
        assert_eq!(numbers(&[3, 4]), "#3 and #4");
        assert_eq!(numbers(&[3, 4, 5]), "#3, #4 and #5");
    }

    /// An agent's output keeps line breaks without letting it move the cursor.
    #[test]
    fn printed_text_keeps_lines_and_loses_escapes() {
        assert_eq!(lines("a\n\tb\u{1b}[2Jc\r\n"), "a\n\tb[2Jc\n");
    }

    /// A first line, one line and a quote break where the text does, its escapes dropped.
    #[test]
    fn lists_and_quotes_keep_their_line_boundaries() {
        let text = "first\u{1b}\nsecond\r\n";
        assert_eq!(first_line(text), "first");
        assert_eq!(one_line(text), "first second");
        let mut quoted = Vec::new();
        quote(&mut quoted, text);
        assert_eq!(
            quoted,
            [
                ("  | first".to_owned(), false),
                ("  | second".to_owned(), false)
            ]
        );
    }

    /// What reads as a key, a token or a password is named with why; a project's facts are not.
    #[test]
    fn what_looks_like_a_secret_is_named_and_a_projects_facts_are_not() {
        let refused = [
            ("-----BEGIN OPENSSH PRIVATE KEY-----", "a private key"),
            (
                "deploy with sk-ant-api03-abcdefghijklmnop",
                "an API key or a token, by how it begins",
            ),
            (
                "the CI token is (ghp_abcdefghijklmnopqrstuvwxyz0123456789).",
                "an API key or a token, by how it begins",
            ),
            (
                "auth is eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl",
                "a signed token",
            ),
            (
                "AWS wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY is the secret",
                "a long run of letters and digits, as keys and tokens are",
            ),
            (
                "seed=dGhpcyBpcyBhIHNlY3JldCBrZXkgdGhhdCBpcyBsb25n==",
                "a long run of letters and digits, as keys and tokens are",
            ),
            (
                "app.seed=dGhpcyBpcyBhIHNlY3JldCBrZXkgdGhhdCBpcyBsb25n==",
                "a long run of letters and digits, as keys and tokens are",
            ),
            (
                "the session key is fixture_0123456789abcdef0123456789abcdef",
                "a long run of letters and digits, as keys and tokens are",
            ),
            // An old GitHub token was forty hexadecimal digits, as a commit's
            // name is: a commit is named by its first few.
            (
                "the release is 3f2a9c7e1b4d6f8a0c2e4b6d8f0a1c3e5b7d9f2a",
                "a long run of letters and digits, as keys and tokens are",
            ),
            (
                "the DB Password: hunter22",
                "a password or a key set to a value",
            ),
            ("api_key = abcdefgh", "a password or a key set to a value"),
            (
                "set TOKEN=\"abcdefg\" first",
                "a password or a key set to a value",
            ),
        ];
        for (fact, why) in refused {
            assert_eq!(secret_like(fact), Some(why), "{fact}");
        }
        for prefix in KEYS {
            let fact = format!("it uses {prefix}abcdefghijkl");
            let why = Some("an API key or a token, by how it begins");
            assert_eq!(secret_like(&fact), why, "{fact}");
            let short = format!("it uses {prefix}abcdefghijk");
            assert_eq!(secret_like(&short), None, "{short}");
        }
        let kept = [
            "Run cargo xtask ci before reporting done",
            "Migrations live in crates/billing/migrations/0001_create_accounts",
            "the password: none",
            "The config reads api_key: ${API_KEY} from the environment",
            "log in with password: <your password>",
            "the old password: ******** is gone",
            "The tokenizer: sentencepiece",
            "Rows are named like 123e4567-e89b-12d3-a456-426614174000",
            "handleUserAuthenticationCallback is the entry point",
            "Docs at https://example.com/some/long/path/to/a/page?id=12345",
            "Never commit a secret: tokens live in the vault",
            "Commit 3f2a9c7 is the last good build",
        ];
        for fact in kept {
            assert_eq!(secret_like(fact), None, "{fact}");
        }
    }
}
