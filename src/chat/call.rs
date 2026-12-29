//! A tool call as far as its agent has described it: what the chat draws it
//! by, and what a person who is asked to allow it is shown.

use std::path::Path;

use serde_json::{Map, Value};

use super::diff::{diff, repeats};
use crate::acp::text;
use crate::text::{exact, quoted};

/// What an agent says of a call, its state and what it printed aside.
const FIELDS: [&str; 7] = [
    "toolCallId",
    "title",
    "name",
    "kind",
    "locations",
    "content",
    "rawInput",
];

/// A tool call, each field as its agent last gave it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Call(Map<String, Value>);

impl Call {
    /// Takes what `update` says of it: what that leaves out, or gives as
    /// null, stays as it was.
    pub(super) fn hear(&mut self, update: &Value) {
        for field in FIELDS {
            if let Some(said) = update.get(field).filter(|said| !said.is_null()) {
                self.0.insert(field.to_owned(), said.clone());
            }
        }
    }

    /// Lets go of all but what kind of call it is, once it is over: what an
    /// agent read and wrote may be long.
    pub(super) fn over(&mut self) {
        self.0.retain(|field, _| field == "kind");
    }

    fn text(&self, field: &str) -> &str {
        self.0
            .get(field)
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    pub(super) fn id(&self) -> &str {
        self.text("toolCallId")
    }

    pub(super) fn title(&self) -> &str {
        self.text("title")
    }

    pub(super) fn kind(&self) -> &str {
        self.text("kind")
    }

    /// Whether it is said to run a command: by its kind or, where that says
    /// nothing of it, by its input. ⚠ What a tool that edits calls a command
    /// is none: it is what that does with a file.
    pub(super) fn runs(&self) -> bool {
        match self.kind() {
            "execute" => true,
            "" | "other" => self.command().is_some(),
            _ => false,
        }
    }

    /// Whether any of its input is written. It may be announced before that,
    /// its title only standing in for one, or without a word of its input:
    /// none then.
    pub(super) fn written(&self) -> Option<bool> {
        let input = self.0.get("rawInput").and_then(Value::as_object);
        input.map(|input| !input.is_empty())
    }

    fn list(&self, field: &str) -> impl Iterator<Item = &Value> + Clone {
        self.0
            .get(field)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
    }

    /// The changes to files it says it makes.
    pub(super) fn changes(&self) -> impl Iterator<Item = &Value> + Clone {
        self.list("content")
            .filter(|part| text(part, "type") == Some("diff"))
    }

    /// The files it says are new that are there already, seen from `cwd`. ⚠
    /// By the protocol such a change is all the file holds then: what it
    /// holds now is lost, and its agent has not said so.
    pub(super) fn replaces(&self, cwd: &Path) -> Vec<String> {
        let new = self
            .changes()
            .filter(|change| text(change, "oldText").is_none());
        let there = |path: &&str| {
            let found = cwd.join(path).metadata();
            found.is_ok_and(|found| found.is_file() && found.len() > 0)
        };
        let mut files: Vec<String> = Vec::new();
        for path in new.filter_map(|change| text(change, "path")).filter(there) {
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

    /// [`Self::command`], and the name it has in the call's input.
    fn commanded(&self) -> Option<(&str, String)> {
        let input = self.0.get("rawInput")?.as_object()?;
        input
            .iter()
            .filter(|(name, _)| names_a_command(name))
            .find_map(|(name, command)| Some((name.as_str(), typed(command)?)))
    }

    /// What its input holds, each by the name it has there, its own id aside.
    fn input(&self) -> Vec<(&str, &Value)> {
        match self.0.get("rawInput") {
            Some(Value::Object(fields)) => fields
                .iter()
                .map(|(name, value)| (name.as_str(), value))
                .filter(|(name, value)| !(names_the_call(name) && **value == *self.id()))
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
        let title = self.title().trim();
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
        let tool = self.text("name");
        if !tool.is_empty() && tool != title {
            lines.push(format!("tool: {}", under("      ", tool)));
        }
        let named = lines.len();
        // What a change shows, and a text of several lines, is not shown
        // again where the input repeats it; any other is shown there alone.
        let changes = self.changes();
        let of_changes =
            changes.flat_map(|change| ["path", "oldText", "newText"].map(|key| text(change, key)));
        let texts = self.list("content").filter_map(|part| said(part));
        let long = texts.filter(|text| text.trim_end().contains('\n'));
        let mut shown: Vec<&str> = of_changes.flatten().chain(long).collect();
        let command = command.as_ref().map(|(name, _)| *name);
        let mut fields = self.input();
        let repeated = |value: &Value| {
            let said = value.as_str();
            said.is_some_and(|said| self.changes().any(|change| repeats(change, said)))
        };
        fields.retain(|(name, value)| {
            Some(*name) != command && !says_nothing(value, &shown) && !repeated(value)
        });
        let below = |text: &str| fields.iter().any(|(_, value)| **value == *text);
        for path in self.list("locations").filter_map(|at| text(at, "path")) {
            if !shown.contains(&path) && !below(path) {
                lines.push(on_one_line(path));
                shown.push(path);
            }
        }
        if above && self.changes().next().is_some() {
            lines.push("(what it changes is just above)".to_owned());
        }
        for part in self.list("content") {
            let block = part.get("content").unwrap_or(&Value::Null);
            let kind = |of| text(of, "type").unwrap_or("of no kind it named");
            match (kind(part), kind(block)) {
                ("diff", _) if above => {}
                ("diff", _) => lines.extend(whole(part)),
                // Where its command prints, which is nothing it would do.
                ("terminal", _) if command.is_some() => {}
                ("content", "text") => {
                    let said = said(part).unwrap_or_default();
                    if !below(said) {
                        let whole = exact(&said.replace("\r\n", "\n"));
                        lines.extend(whole.trim_end().lines().map(|line| format!("| {line}")));
                    }
                }
                (kind, of) => {
                    let kind = if kind == "content" { of } else { kind };
                    lines.push(format!(
                        "(and content this chat cannot show: {})",
                        on_one_line(kind)
                    ));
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
        match self.kind() {
            "read" => "to read",
            "edit" => "to change files",
            "delete" => "to delete",
            "move" => "to move or rename files",
            "search" => "to search",
            "execute" => "to run something",
            "fetch" => "to fetch from outside",
            "switch_mode" => "to change its mode",
            _ => "permission",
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
fn is_one_of(name: &str, known: &[&str]) -> bool {
    let name: String = name.chars().filter(|c| c.is_alphanumeric()).collect();
    known.iter().any(|known| name.eq_ignore_ascii_case(known))
}

/// `change`, to a file, as one who is asked to allow it is shown it.
pub(super) fn whole(change: &Value) -> Vec<String> {
    let mut lines = diff(change, true);
    // Its path alone would not say what becomes of the file.
    let was = text(change, "oldText").unwrap_or_default();
    if was.is_empty() && text(change, "newText") == Some("") {
        lines.push("  (empty)".to_owned());
    }
    lines
}

/// The text of `part`, of a call's content, when it is one.
fn said(part: &Value) -> Option<&str> {
    let block = part.get("content")?;
    let is = |of, kind| text(of, "type") == Some(kind);
    (is(part, "content") && is(block, "text")).then(|| text(block, "text"))?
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
