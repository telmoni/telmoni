//! What a line for a shell starts, read as that would: the commands in it, each
//! as its words, and those that one of them is given to start. ⚠ An agent writes
//! such a line: none takes long to read, or ends the chat.

use std::iter::Peekable;
use std::str::Chars;

/// Programs that start another: it is named among their words, or a word of
/// theirs holds a line of commands.
const STARTS: &[&str] = &[
    "sudo", "doas", "su", "env", "nice", "ionice", "nohup", "time", "timeout", "stdbuf", "setsid",
    "exec", "command", "builtin", "eval", "xargs", "parallel", "watch", "busybox", "toybox", "ssh",
    "npx", "bunx", "bundle", "uv", "uvx", "poetry", "wsl", "start",
];

/// Programs that start another behind one of these words: in a container, or
/// one that a package has.
const WITHIN: &[(&[&str], &[&str])] = &[
    (
        &[
            "docker",
            "podman",
            "nerdctl",
            "docker-compose",
            "kubectl",
            "oc",
        ],
        &["exec", "run", "debug"],
    ),
    (&["npm", "pnpm", "yarn"], &["exec", "dlx", "x"]),
];

/// Those that start one by its name alone, and the words that are none.
const BY_NAME: &[&str] = &["pnpm", "yarn"];
const ITS_OWN: &[&str] = &["rm", "unlink"];

/// Shells: what they read, or are given as a word, is lines of commands.
const SHELLS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "ash",
    "fish",
    "powershell",
    "pwsh",
    "cmd",
];

/// What can stand before a command in a line of a shell's.
const BEFORE: &[&str] = &[
    "if", "then", "else", "elif", "while", "until", "do", "!", "{", "}",
];

/// How far a command in a command is followed, and how many of the words behind
/// a program that starts another are looked at. ⚠ An agent writes them.
pub(super) const DEEPEST: usize = 8;
pub(super) const WORDS: usize = 64;

/// The words of what `program`, by its [`name`], starts with `rest` as its own:
/// each place where that may begin, as far as it is looked for. None of a
/// program that starts nothing.
pub(super) fn begins<'w>(program: &str, rest: &'w [String]) -> Vec<&'w [String]> {
    let within = WITHIN.iter().find(|(names, _)| names.contains(&program));
    let behind = within.and_then(|(_, behind)| {
        let at = rest
            .iter()
            .position(|word| behind.contains(&word.as_str()))?;
        rest.get(at + 1..)
    });
    if behind.is_none() && BY_NAME.contains(&program) {
        let first = rest.iter().position(|word| !word.starts_with('-'));
        let first = first.filter(|&at| !ITS_OWN.contains(&rest[at].as_str()));
        return first.map(|at| &rest[at..]).into_iter().collect();
    }
    let known = STARTS.contains(&program) || SHELLS.contains(&program);
    let Some(behind) = behind.or(known.then_some(rest)) else {
        return Vec::new();
    };
    (0..behind.len().min(WORDS))
        .map(|at| &behind[at..])
        .collect()
}

/// The commands that `line` starts, those that others among them are given to
/// start too: each as its words.
pub(crate) fn started(line: &str) -> Vec<Vec<String>> {
    let mut all = Vec::new();
    let mut left: Vec<(usize, Vec<String>)> =
        read(line, 0).into_iter().map(|one| (0, one)).collect();
    while let Some((deep, words)) = left.pop() {
        let words = led(&words);
        let Some((program, rest)) = words.split_first() else {
            continue;
        };
        if deep < DEEPEST && all.len() < WORDS {
            for words in begins(&name(program), rest) {
                let first = &words[0];
                if first.contains(char::is_whitespace) {
                    left.extend(read(first, deep + 1).into_iter().map(|one| (deep + 1, one)));
                } else if !first.starts_with('-') {
                    left.push((DEEPEST, words.to_vec()));
                }
            }
        }
        all.push(words.to_vec());
    }
    all
}

/// `words` without what can stand before a command.
pub(super) fn led(words: &[String]) -> &[String] {
    let sets = |word: &str| {
        word.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        })
    };
    let before = |word: &&String| BEFORE.contains(&word.as_str()) || sets(word);
    &words[words.iter().take_while(before).count()..]
}

/// The name of the program that `word` starts: no folder, ending or version.
pub(super) fn name(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    let bare = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    if bare.is_empty() { name } else { bare }.to_owned()
}

/// The commands in `line`, each as its words, as a shell parts them; those in
/// `$(…)` and the like too. ⚠ `deep` commands in others down: past
/// [`DEEPEST`] they are read as if they stood beside each other.
pub(super) fn read(line: &str, deep: usize) -> Vec<Vec<String>> {
    let mut reader = Reader {
        rest: line.chars().peekable(),
        found: Vec::new(),
        awaited: Vec::new(),
    };
    reader.commands(None, deep);
    reader.found
}

struct Reader<'l> {
    rest: Peekable<Chars<'l>>,
    found: Vec<Vec<String>>,
    /// Where each text ends that a command is given on the lines after it.
    awaited: Vec<String>,
}

/// What the word being read is to its command.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Next {
    #[default]
    Word,
    /// A file it reads or writes.
    File,
    /// The line that ends a text it is given.
    End,
}

/// The command being read.
#[derive(Default)]
struct Command {
    words: Vec<String>,
    word: Option<String>,
    next: Next,
}

impl Reader<'_> {
    /// Reads commands up to `until`, or to the end.
    fn commands(&mut self, until: Option<char>, deep: usize) {
        let mut now = Command::default();
        let mut line = self.found.len();
        while let Some(c) = self.rest.next() {
            match c {
                c if Some(c) == until => break,
                '\\' => match self.rest.next() {
                    Some('\n') | None => {}
                    Some(c) => now.word.get_or_insert_default().push(c),
                },
                '\'' => {
                    let word = now.word.get_or_insert_default();
                    word.extend(self.rest.by_ref().take_while(|c| *c != '\''));
                }
                '"' => self.quoted(now.word.get_or_insert_default(), deep),
                '`' => self.within('`', deep),
                '$' => match self.rest.peek() {
                    Some('(') => {
                        self.rest.next();
                        now.word.get_or_insert_default();
                        self.within(')', deep);
                    }
                    Some('\'' | '"') => {}
                    _ => now.word.get_or_insert_default().push('$'),
                },
                '#' if now.word.is_none() => while self.rest.next_if(|c| *c != '\n').is_some() {},
                '&' if self.rest.peek() == Some(&'>') => {}
                '\n' => {
                    self.ends(&mut now);
                    self.given(line, deep);
                    line = self.found.len();
                }
                '(' => {
                    self.ends(&mut now);
                    self.within(')', deep);
                }
                ';' | '&' | '|' | ')' => self.ends(&mut now),
                '<' | '>' => self.redirects(c, &mut now),
                c if c.is_whitespace() => self.ends_word(&mut now),
                c => now.word.get_or_insert_default().push(c),
            }
        }
        self.ends(&mut now);
    }

    /// What `$(…)`, or the like, holds up to `until`.
    fn within(&mut self, until: char, deep: usize) {
        if deep < DEEPEST {
            self.commands(Some(until), deep + 1);
        }
    }

    /// Adds what stands in double quotes to `word`.
    fn quoted(&mut self, word: &mut String, deep: usize) {
        while let Some(c) = self.rest.next() {
            match c {
                '"' => return,
                '\\' => match self.rest.next() {
                    Some('\n') | None => {}
                    Some(c @ ('"' | '\\' | '$' | '`')) => word.push(c),
                    Some(c) => word.extend(['\\', c]),
                },
                '`' => self.within('`', deep),
                '$' if self.rest.next_if_eq(&'(').is_some() => self.within(')', deep),
                c => word.push(c),
            }
        }
    }

    /// Reads on behind `c`, `<` or `>`.
    fn redirects(&mut self, c: char, now: &mut Command) {
        // `2>` names what is written, and is no word of the command.
        let digits = |word: &mut String| word.chars().all(|c| c.is_ascii_digit());
        now.word.take_if(digits);
        self.ends_word(now);
        let doubled = self.rest.next_if_eq(&c).is_some();
        now.next = Next::File;
        if c == '<' && doubled {
            now.next = Next::End;
            if self.rest.next_if_eq(&'<').is_some() {
                now.next = Next::Word;
            }
            self.rest.next_if_eq(&'-');
        } else {
            self.rest.next_if(|c| matches!(c, '&' | '|'));
        }
    }

    fn ends_word(&mut self, now: &mut Command) {
        let Some(word) = now.word.take() else {
            return;
        };
        match std::mem::take(&mut now.next) {
            Next::Word => now.words.push(word),
            Next::File => {}
            Next::End => self.awaited.push(word),
        }
    }

    fn ends(&mut self, now: &mut Command) {
        self.ends_word(now);
        now.next = Next::Word;
        if !now.words.is_empty() {
            self.found.push(std::mem::take(&mut now.words));
        }
    }

    /// Reads the texts given on the lines that follow to the commands from
    /// `line` on: as commands where one of these is a shell, else as none.
    fn given(&mut self, line: usize, deep: usize) {
        let runs = |words: &Vec<String>| {
            let mut names = led(words).iter().take(WORDS).map(|word| name(word));
            names.any(|name| SHELLS.contains(&name.as_str()) || name == "ssh")
        };
        let awaited = std::mem::take(&mut self.awaited);
        let read_on = !awaited.is_empty() && deep < DEEPEST && self.found[line..].iter().any(runs);
        for end in awaited {
            let mut text = String::new();
            while self.rest.peek().is_some() {
                let next: String = self.rest.by_ref().take_while(|c| *c != '\n').collect();
                if next.trim() == end {
                    break;
                }
                text.push_str(&next);
                text.push('\n');
            }
            if read_on {
                self.found.extend(read(&text, deep + 1));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a line starts is found below what starts it, and is no more than
    /// the line has.
    #[test]
    fn what_a_line_starts_is_found_below_what_starts_it() {
        for (line, one) in [
            ("./watch.sh &", "./watch.sh"),
            ("cd web && nohup ./watch.sh >/dev/null 2>&1 &", "./watch.sh"),
            ("bash -c './watch.sh a &'", "./watch.sh a"),
            ("docker compose exec -T db psql -c x", "psql -c x"),
            ("kubectl exec pod -- rm -rf /data", "rm -rf /data"),
            ("pnpm dlx rimraf dist", "rimraf dist"),
            ("yarn --silent rimraf dist", "rimraf dist"),
        ] {
            let all: Vec<String> = started(line).iter().map(|words| words.join(" ")).collect();
            assert!(all.iter().any(|all| all == one), "{line}: {all:?}");
        }
        for line in [
            "yarn rm lodash",
            "npm install rimraf",
            "docker build -t rm .",
        ] {
            assert_eq!(started(line).len(), 1, "{line}");
        }
        assert!(started(&"sudo ".repeat(5_000)).len() <= 2 * WORDS + 1);
        assert!(started(&"sh -c 'ls';".repeat(5_000)).len() <= 10_000);
    }
}
