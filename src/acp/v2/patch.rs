//! Changes to files, which v2 has as one patch and v1 as the text before and
//! after each.

use serde_json::{Value, json};

use crate::acp::text;

/// `part`, of what a call holds, as v1 has it: a change to several files, or
/// in several places of one, is a part for each. ⚠ Where the patch and what
/// it is said to change differ, each is shown.
pub(super) fn parts(part: &Value) -> Vec<Value> {
    let changes = part.get("changes").and_then(Value::as_array);
    let Some(changes) = changes.filter(|_| text(part, "type") == Some("diff")) else {
        return vec![part.clone()];
    };
    let patch = &part["patch"];
    let known = text(patch, "format") == Some("git_patch");
    let mut files = patched(text(patch, "text").filter(|_| known).unwrap_or_default());
    let mut parts = Vec::new();
    for change in changes {
        let of = |file: &mut Patched| file.path.as_deref() == text(change, "path");
        let whole = json!({ "type": "diff", "path": change["path"],
            "operation": change["operation"], "oldPath": change["oldPath"] });
        match files
            .extract_if(.., of)
            .next()
            .filter(|file| !file.runs.is_empty())
        {
            Some(file) => parts.extend(file.parts(&whole)),
            None => parts.push(whole),
        }
    }
    for file in files {
        parts.extend(file.parts(&json!({ "type": "diff", "path": file.path })));
    }
    parts
}

/// A file in a patch.
#[derive(Default)]
struct Patched {
    path: Option<String>,
    /// Whether it was there before.
    was: bool,
    /// Each run of lines changed in it, as they were and as they are.
    runs: Vec<(String, String)>,
}

impl Patched {
    /// Each run changed in it, as a part like `whole`, which is of the file.
    fn parts(&self, whole: &Value) -> impl Iterator<Item = Value> {
        self.runs.iter().map(move |(was, is)| {
            let mut part = whole.clone();
            part["oldText"] = json!(self.was.then_some(was));
            part["newText"] = json!(is);
            part
        })
    }
}

/// The files `patch`, as Git writes one, is of.
fn patched(patch: &str) -> Vec<Patched> {
    let mut files: Vec<Patched> = Vec::new();
    // How many lines of each side its run still has, and which sides the
    // line before is of.
    let (mut left, mut sides) = ((0, 0), (false, false));
    for line in patch.split_inclusive('\n') {
        let line = line.strip_suffix('\n').unwrap_or(line);
        if line.starts_with("diff --git ") {
            files.push(Patched::default());
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        if let Some(header) = line.strip_prefix("@@ ") {
            left = lengths(header).unwrap_or((usize::MAX, usize::MAX));
            file.runs.push(Default::default());
            continue;
        }
        let Some((was, is)) = file.runs.last_mut() else {
            if let Some(path) = line.strip_prefix("--- ") {
                file.path = named(path);
                file.was = file.path.is_some();
            } else if let Some(path) = line.strip_prefix("+++ ").and_then(named) {
                file.path = Some(path);
            }
            continue;
        };
        if line.starts_with('\\') {
            // The line before it has no newline at its end.
            for (of, side) in [(sides.0, was), (sides.1, is)] {
                if of && side.ends_with('\n') {
                    side.pop();
                }
            }
            continue;
        }
        // Git can be told to leave a line that is empty on both sides bare.
        let bare = line.is_empty();
        if bare && (left.0 == 0 || left.1 == 0) {
            continue;
        }
        sides = (!line.starts_with('+'), !line.starts_with('-'));
        let text = line.strip_prefix(['+', '-', ' ']).unwrap_or(line);
        for (of, side, left) in [(sides.0, was, &mut left.0), (sides.1, is, &mut left.1)] {
            if of {
                side.push_str(text);
                side.push('\n');
                *left = left.saturating_sub(1);
            }
        }
    }
    files
}

/// How many lines a run of a patch has on each side, by its `header`.
fn lengths(header: &str) -> Option<(usize, usize)> {
    let mut sides = header.split(' ').map(|side| {
        let count = side.split_once(',').map_or("1", |(_, count)| count);
        count.parse().ok()
    });
    Some((sides.next()??, sides.next()??))
}

/// The path a line of a patch names, which Git puts in quotes where it has a
/// letter that would not show plainly; none for no file.
fn named(name: &str) -> Option<String> {
    // Behind a name with a space in it Git puts a tab.
    let name = name.strip_suffix('\t').unwrap_or(name);
    if name == "/dev/null" {
        return None;
    }
    let quoted = name
        .strip_prefix('"')
        .and_then(|name| name.strip_suffix('"'));
    let Some(quoted) = quoted else {
        return Some(name.to_owned());
    };
    let mut plain = Vec::with_capacity(quoted.len());
    let mut bytes = quoted.bytes();
    while let Some(byte) = bytes.next() {
        plain.push(match byte {
            b'\\' => match bytes.next()? {
                b'a' => 7,
                b'b' => 8,
                b't' => 9,
                b'n' => 10,
                b'v' => 11,
                b'f' => 12,
                b'r' => 13,
                first @ b'0'..=b'7' => {
                    let digits = [first, bytes.next()?, bytes.next()?];
                    u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 8).ok()?
                }
                other => other,
            },
            byte => byte,
        });
    }
    String::from_utf8(plain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each run of a patch is read as Git writes it: how long one is says
    /// which lines are its own, whatever they look like.
    #[test]
    fn a_patch_is_read_as_git_writes_it() {
        for (patch, read) in [
            // Nothing is told of the length of a run of one line, and what
            // follows the lengths is not its text.
            (
                "--- /w/a\n+++ /w/a\n@@ -3 +3 @@ fn main() {, 1\n-old\n+new\n",
                vec![("/w/a", Some("old\n"), "new\n")],
            ),
            // How lines end is theirs, and that the last does not end.
            (
                "--- /w/a\n+++ /w/a\n@@ -1,2 +1,2 @@\n one\r\n-two\r\n+2\r\n\\ No newline at end \
                 of file\n",
                vec![("/w/a", Some("one\r\ntwo\r\n"), "one\r\n2\r")],
            ),
            (
                "--- /w/a\n+++ /w/a\n@@ -1,2 +1,2 @@\n one\n-two\n\\ No newline at end of file\n\
                 +two\n",
                vec![("/w/a", Some("one\ntwo"), "one\ntwo\n")],
            ),
            // An empty line both sides have may have lost its space.
            (
                "--- /w/a\n+++ /w/a\n@@ -1,3 +1,3 @@\n one\n\n-two\n+2\n\n",
                vec![("/w/a", Some("one\n\ntwo\n"), "one\n\n2\n")],
            ),
            // Lines of a file that look like a header of one, and like a run.
            (
                "--- /w/a\n+++ /w/a\n@@ -1,3 +1,2 @@\n--- x\n-@@ -1 +1 @@\n+++ y\n end\n@@ -9 +8,0 @@\n\
                 -last\n",
                vec![
                    ("/w/a", Some("-- x\n@@ -1 +1 @@\nend\n"), "++ y\nend\n"),
                    ("/w/a", Some("last\n"), ""),
                ],
            ),
            // A file that was not there, one that is gone, and names Git
            // marks the end of or puts in quotes.
            (
                "new file mode 100644\n--- /dev/null\n+++ /w/a b\t\n@@ -0,0 +1 @@\n+new\n",
                vec![("/w/a b", None, "new\n")],
            ),
            (
                "deleted file mode 100644\n--- \"/w/caf\\303\\251 \\\"q\\\"\\t\\\\\"\n+++ /dev/null\n\
                 @@ -1 +0,0 @@\n-old\n",
                vec![("/w/caf\u{e9} \"q\"\t\\", Some("old\n"), "")],
            ),
            // One with no run in it, and names Git would not write.
            ("--- \"/w/a\\9\"\n+++ \"/w/a\\777\"\n", vec![]),
        ] {
            let mut change = json!({ "type": "diff", "changes": [],
                "patch": { "format": "git_patch", "text": format!("diff --git x y\n{patch}") } });
            let shown = |change: &Value| -> Vec<Value> { parts(change) };
            let read: Vec<Value> = read
                .into_iter()
                .map(|(path, was, is)| {
                    json!({ "type": "diff", "path": path, "oldText": was, "newText": is })
                })
                .collect();
            assert_eq!(shown(&change), read, "{patch}");
            // One in a form that is not known says nothing.
            change["patch"]["format"] = json!("git_patch_2");
            assert_eq!(shown(&change), Vec::<Value>::new(), "{patch}");
        }
    }
}
