//! A tool call as a person sees it: what the chat draws it by, and what one
//! who is asked to allow it is shown.

use std::path::Path;

use serde_json::Value;

use super::diff::{diff, repeats};
use crate::acp::event::{Block, Call, FileChange, Kind, Part};
use crate::text::{exact, quoted};

impl Call {
    /// Whether it is said to run a command: by its kind or, where that says
    /// nothing of it, by its input. ⚠ What a tool that edits calls a command
    /// is none: it is what that does with a file.
    pub(super) fn runs(&self) -> bool {
        match self.kind {
            Kind::Execute => true,
            Kind::Other => self.command().is_some(),
            _ => false,
        }
    }

    /// Whether any of its input is written. It may be announced before that,
    /// its title only standing in for one, or without a word of its input:
    /// none then.
    pub(super) fn written(&self) -> Option<bool> {
        let input = self.input.as_ref().and_then(Value::as_object);
        input.map(|input| !input.is_empty())
    }

    /// The files it says are new that are there already, seen from `cwd`. ⚠
    /// By the protocol such a change is all the file holds then: what it
    /// holds now is lost, and its agent has not said so.
    pub(super) fn replaces(&self, cwd: &Path) -> Vec<String> {
        let new = self.changes().filter(|change| change.old_text.is_none());
        let there = |path: &&str| {
            let found = cwd.join(path).metadata();
            found.is_ok_and(|found| found.is_file() && found.len() > 0)
        };
        let mut files: Vec<String> = Vec::new();
        for path in new
            .filter_map(|change| change.path.as_deref())
            .filter(there)
        {
            let path = on_one_line(path);
            if !files.contains(&path) {
                files.push(path);
            }
        }
        files
    }

    /// The command it runs, as it would be typed, when it says one.
    pub(super) fn command(&self) -> Option<String> {
        self.commanded().map(|(_, command)| command)
    }

    /// [`Self::command`], or its title where it is to run one and says none: an
    /// agent may name it there alone.
    pub(super) fn line(&self) -> Option<String> {
        let title = self.title.trim().trim_matches('`');
        let named = self.kind == Kind::Execute && !title.is_empty();
        self.command().or_else(|| named.then(|| title.to_owned()))
    }

    /// [`Self::command`], and the name it has in the call's input.
    fn commanded(&self) -> Option<(&str, String)> {
        let input = self.input.as_ref()?.as_object()?;
        input
            .iter()
            .filter(|(name, _)| names_a_command(name))
            .find_map(|(name, command)| Some((name.as_str(), typed(command)?)))
    }

    /// What its input holds, each by the name it has there, its own id aside.
    fn fields(&self) -> Vec<(&str, &Value)> {
        match &self.input {
            Some(Value::Object(fields)) => fields
                .iter()
                .map(|(name, value)| (name.as_str(), value))
                .filter(|(name, value)| !(names_the_call(name) && **value == *self.id))
                .collect(),
            Some(input) => vec![("input", input)],
            None => Vec::new(),
        }
    }

    /// All it would do, a line each, for one who is asked whether it may: its
    /// command whole, else what kind of thing `by` asks for; its title, as
    /// the words of `by`, and the tool it is a call of; then each path, change
    /// and text, and what else its input holds, by the name it has there:
    /// that says which of two paths a file goes to, say. `above` says its
    /// changes are on the screen already, just before. ⚠ What it said and
    /// this cannot show is said to be there: a yes is to all of it.
    pub(super) fn described(&self, by: &str, above: bool) -> Vec<String> {
        let command = self.commanded();
        let title = self.title.trim();
        let mut lines = Vec::new();
        if let Some((_, command)) = &command {
            lines.push(format!("$ {}", under("    ", command)));
            // It may say what the command does not: where that runs, say.
            if !command.contains(title.trim_matches('`')) {
                lines.push(format!("{by} calls it: \"{}\"", under("    ", title)));
            }
        } else {
            let said = match title {
                "" => String::new(),
                title => format!(": \"{}\"", under("    ", title)),
            };
            lines.push(format!("{by} asks {}{said}", self.asked_for()));
        }
        if !self.tool.is_empty() && self.tool != title {
            lines.push(format!("tool: {}", under("      ", &self.tool)));
        }
        let named = lines.len();
        // What a change shows, and a text of several lines, is not shown
        // again where the input repeats it; any other is shown there alone.
        let of_changes = self.changes().flat_map(|change| {
            let of = [&change.path, &change.old_text, &change.new_text];
            of.map(Option::as_deref)
        });
        let texts = self.content.iter().filter_map(Part::text);
        let long = texts.filter(|text| text.trim_end().contains('\n'));
        let mut shown: Vec<&str> = of_changes.flatten().chain(long).collect();
        let command = command.as_ref().map(|(name, _)| *name);
        let mut fields = self.fields();
        let repeated = |value: &Value| {
            let said = value.as_str();
            said.is_some_and(|said| self.changes().any(|change| repeats(change, said)))
        };
        fields.retain(|(name, value)| {
            Some(*name) != command && !says_nothing(value, &shown) && !repeated(value)
        });
        let below = |text: &str| fields.iter().any(|(_, value)| **value == *text);
        for at in &self.locations {
            let path = at.path.as_str();
            if !shown.contains(&path) && !below(path) {
                lines.push(on_one_line(path));
                shown.push(path);
            }
        }
        if above && self.changes().next().is_some() {
            lines.push("(what it changes is just above)".to_owned());
        }
        let hidden =
            |kind: &str| format!("(and content this chat cannot show: {})", on_one_line(kind));
        for part in &self.content {
            match part {
                Part::Change(_) if above => {}
                Part::Change(change) => lines.extend(whole(change)),
                // Where its command prints, which is nothing it would do.
                Part::Terminal(_) if command.is_some() => {}
                Part::Terminal(_) => lines.push(hidden("terminal")),
                Part::Block(Block::Text(said)) => {
                    if !below(said) {
                        let whole = exact(&said.replace("\r\n", "\n"));
                        lines.extend(whole.trim_end().lines().map(|line| format!("| {line}")));
                    }
                }
                Part::Block(Block::Other { kind, .. }) | Part::Other(kind) => {
                    lines.push(hidden(kind));
                }
            }
        }
        let field = |(name, value): &(&str, &Value)| {
            let name = on_one_line(name);
            format!("{name}: {}", held(value))
        };
        lines.extend(fields.iter().map(field));
        if lines.len() == named && command.is_none() {
            lines.push("(it said no more of what this does)".to_owned());
        }
        lines
    }

    /// What it asks for, by its kind.
    fn asked_for(&self) -> &'static str {
        match self.kind {
            Kind::Read => "to read",
            Kind::Edit => "to change files",
            Kind::Delete => "to delete",
            Kind::Move => "to move or rename files",
            Kind::Search => "to search",
            Kind::Execute => "to run something",
            Kind::Fetch => "to fetch from outside",
            Kind::SwitchMode => "to change its mode",
            Kind::Think | Kind::Other => "permission",
        }
    }
}

/// Whether `name` is one that agents have for the command in a call's input:
/// the protocol leaves the input to them.
fn names_a_command(name: &str) -> bool {
    is_one_of(name, &["command", "commandline", "cmd"])
}

/// Whether `name` is one that agents have for the id of the call itself.
fn names_the_call(name: &str) -> bool {
    is_one_of(name, &["callid", "toolcallid", "tooluseid"])
}

/// Whether `name` is one of `known`, however its words are parted.
pub(super) fn is_one_of(name: &str, known: &[&str]) -> bool {
    let name: String = name.chars().filter(|c| c.is_alphanumeric()).collect();
    known.iter().any(|known| name.eq_ignore_ascii_case(known))
}

/// `change`, to a file, as one who is asked to allow it is shown it.
pub(super) fn whole(change: &FileChange) -> Vec<String> {
    let mut lines = diff(change, true);
    // Its path alone would not say what becomes of the file.
    let was = change.old_text.as_deref().unwrap_or_default();
    if was.is_empty() && change.new_text.as_deref() == Some("") {
        lines.push("  (empty)".to_owned());
    }
    lines
}

/// `text` whole, on one line: a name with a line of its own would read as
/// one of the chat's.
pub(super) fn on_one_line(text: &str) -> String {
    exact(text).replace('\n', "\\n")
}

/// `command` as it would be typed: a line as it is, words as a shell would
/// have to be given them.
fn typed(command: &Value) -> Option<String> {
    let line = match command {
        Value::String(line) => line.clone(),
        Value::Array(words) => words
            .iter()
            .map(|word| word.as_str().map(quoted))
            .collect::<Option<Vec<_>>>()?
            .join(" "),
        _ => return None,
    };
    (!line.trim().is_empty()).then_some(line)
}

/// Whether `value`, of a call's input, adds nothing to what is `shown`.
fn says_nothing(value: &Value, shown: &[&str]) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty() || shown.contains(&text.as_str()),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

/// `value`, of a call's input, whole: its lines after the first set in.
fn held(value: &Value) -> String {
    match value {
        Value::String(text) => under("      ", text),
        value => exact(&value.to_string()),
    }
}

/// `text` whole, each line after the first on its own, behind `margin`.
/// ⚠ Joined up, a command's lines read as another command than the one that
/// runs, or that the person is asked to allow.
pub(super) fn under(margin: &str, text: &str) -> String {
    exact(text.trim_end()).replace('\n', &format!("\n{margin}"))
}
