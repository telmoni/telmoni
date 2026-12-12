//! A file's change read from a Git patch: the old and new lines of each hunk.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use agent_client_protocol::v2::schema;

use crate::acp::protocol;

/// V1 has no operation or binary diff. A description carries the affected names alongside it.
pub(crate) const CHANGE_PATHS: &str = "telmoni.dev/changed-paths";

pub(super) fn changes(diff: &schema::Diff, cwd: &Path) -> Vec<protocol::ToolCallContent> {
    use schema::DiffChangeOperation as Op;
    let patch = diff
        .patch
        .as_ref()
        .filter(|p| p.format == schema::DiffPatchFormat::GitPatch);
    let mut files = patch.map_or_else(HashMap::new, |p| patched(&p.text, cwd));
    let mut parts = Vec::new();
    for change in &diff.changes {
        let (operation, from, to) = match &change.operation {
            Op::Add(change) => ("Added", None, Some(&change.path.0)),
            Op::Delete(change) => ("Deleted", Some(&change.path.0), None),
            Op::Modify(change) => ("Modified", Some(&change.path.0), Some(&change.path.0)),
            Op::Move(change) => ("Moved", Some(&change.old_path.0), Some(&change.path.0)),
            Op::Copy(change) => ("Copied", Some(&change.old_path.0), Some(&change.path.0)),
            _ => continue,
        };
        let Some(path) = to.or(from) else { continue };
        let missing = PathBuf::from("/dev/null");
        let key = (
            from.unwrap_or(&missing).clone(),
            to.unwrap_or(&missing).clone(),
        );
        let binary = change.file_type == Some(schema::DiffFileType::Binary);
        let hunks = files.remove(&key).unwrap_or_default();
        if binary || hunks.is_empty() || from != to {
            let mut names = vec![path];
            let mut summary = format!("{operation} {}", path.display());
            if let (Some(before), Some(after)) = (from, to)
                && before != after
            {
                summary = format!("{operation} {} to {}", before.display(), after.display());
                if matches!(change.operation, Op::Move(_)) {
                    names.insert(0, before);
                }
            }
            if binary {
                summary.push_str(" (binary)");
            } else if hunks.is_empty() && from == to {
                summary.push_str(" (no text patch)");
            }
            let mut meta = protocol::Meta::new();
            if let Ok(paths) = serde_json::to_value(names) {
                meta.insert(CHANGE_PATHS.into(), paths);
            }
            parts.push(protocol::ToolCallContent::Content(
                protocol::Content::new(summary).meta(meta),
            ));
        }
        if !binary {
            for (old, new) in hunks {
                parts.push(
                    protocol::Diff::new(path.clone(), new)
                        .old_text(from.map(|_| old))
                        .into(),
                );
            }
        }
    }
    parts
}

type Hunks = HashMap<(PathBuf, PathBuf), Vec<(String, String)>>;

/// The hunk counts distinguish actual headers from file content beginning with "-- " or "++ ".
fn patched(patch: &str, cwd: &Path) -> Hunks {
    let mut files = Hunks::new();
    let mut file = None;
    let mut lines = patch.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        if line.starts_with("diff ") {
            file = None;
        } else if let Some(from) = line.strip_prefix("--- ") {
            file = None;
            if let Some(to) = lines
                .next_if(|line| line.starts_with("+++ "))
                .and_then(|line| line.strip_prefix("+++ "))
            {
                file = header_path(from, "a/", cwd).zip(header_path(to, "b/", cwd));
            }
        } else if let Some((remaining_old, remaining_new)) = hunk_counts(line)
            && let Some(file) = &file
        {
            let (mut left, mut right) = (remaining_old, remaining_new);
            let (mut old, mut new) = (String::new(), String::new());
            while left != 0 || right != 0 {
                let Some(&next) = lines.peek() else { break };
                let (take_old, take_new, content) = match next.as_bytes().first() {
                    Some(b' ') if left > 0 && right > 0 => {
                        (true, true, next.get(1..).unwrap_or_default())
                    }
                    Some(b'-') if left > 0 => (true, false, next.get(1..).unwrap_or_default()),
                    Some(b'+') if right > 0 => (false, true, next.get(1..).unwrap_or_default()),
                    // Git can suppress the leading space on an empty context line.
                    Some(b'\n') if left > 0 && right > 0 => (true, true, next),
                    _ => break,
                };
                lines.next();
                let no_newline = lines
                    .next_if(|line| {
                        line.trim_end_matches(['\n', '\r']) == "\\ No newline at end of file"
                    })
                    .is_some();
                let content = if no_newline {
                    content.strip_suffix('\n').unwrap_or(content)
                } else {
                    content
                };
                if take_old {
                    left -= 1;
                    old.push_str(content);
                }
                if take_new {
                    right -= 1;
                    new.push_str(content);
                }
            }
            if left == 0 && right == 0 {
                files.entry(file.clone()).or_default().push((old, new));
            }
        }
    }
    files
}

fn hunk_counts(header: &str) -> Option<(usize, usize)> {
    let ranges = header.strip_prefix("@@ -")?.split_once(" @@")?.0;
    let (old, new) = ranges.split_once(" +")?;
    let count = |range: &str| -> Option<usize> {
        let (start, count) = range.split_once(',').unwrap_or((range, "1"));
        start.parse::<usize>().ok()?;
        count.parse().ok()
    };
    Some((count(old)?, count(new)?))
}

/// Git quotes unusual filename bytes with C escapes and three-digit octal.
fn header_path(raw: &str, prefix: &str, cwd: &Path) -> Option<PathBuf> {
    let name = raw.trim_end_matches(['\r', '\n']).split('\t').next()?;
    let decoded;
    let name = if let Some(quoted) = name.strip_prefix('"') {
        let mut bytes = quoted.strip_suffix('"')?.bytes();
        let mut out = Vec::new();
        while let Some(byte) = bytes.next() {
            let byte = if byte == b'\\' {
                match bytes.next()? {
                    b'a' => 7,
                    b'b' => 8,
                    b't' => b'\t',
                    b'n' => b'\n',
                    b'v' => 11,
                    b'f' => 12,
                    b'r' => b'\r',
                    c @ (b'"' | b'\\') => c,
                    c @ b'0'..=b'3' => {
                        let d = bytes.next()?.checked_sub(b'0')?;
                        let e = bytes.next()?.checked_sub(b'0')?;
                        if d > 7 || e > 7 {
                            return None;
                        }
                        (c - b'0') * 64 + d * 8 + e
                    }
                    _ => return None,
                }
            } else {
                byte
            };
            out.push(byte);
        }
        decoded = String::from_utf8(out).ok()?;
        decoded.as_str()
    } else {
        name
    };
    Some(cwd.join(name.strip_prefix(prefix).unwrap_or(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A patch of several files gives each change its own old and new lines.
    #[test]
    fn a_patch_is_read_a_file_at_a_time() {
        let patch = "diff --git /w/a.txt /w/a.txt\n--- /w/a.txt\n+++ /w/a.txt\n@@ -1,3 +1,3 @@\n \
                     top\n-old\n+new\n\n@@ -9 +9 @@\n-far\n+near\n\\ No newline at end of file\n\
                     diff --git /dev/null /w/b.txt\n--- /dev/null\n+++ /w/b.txt\n@@ -0,0 +1 @@\n+made\n\
                     diff --git /w/c.txt /dev/null\n--- /w/c.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n";
        let files = patched(patch, Path::new("/w"));
        let key = |from: &str, to: &str| (PathBuf::from(from), PathBuf::from(to));
        let pair = |old: &str, new: &str| (old.to_owned(), new.to_owned());
        assert_eq!(
            files.get(&key("/w/a.txt", "/w/a.txt")).unwrap(),
            &[pair("top\nold\n\n", "top\nnew\n\n"), pair("far\n", "near")]
        );
        assert_eq!(
            files.get(&key("/dev/null", "/w/b.txt")).unwrap(),
            &[pair("", "made\n")]
        );
        assert_eq!(
            files.get(&key("/w/c.txt", "/dev/null")).unwrap(),
            &[pair("gone\n", "")]
        );
        assert!(!files.contains_key(&key("/w/d.txt", "/w/d.txt")));
        let rooted = "--- a/src/e.txt\n+++ b/src/e.txt\n@@ -1 +1 @@\n-was\n+is\n";
        assert_eq!(
            patched(rooted, Path::new("/w"))
                .get(&key("/w/src/e.txt", "/w/src/e.txt"))
                .unwrap(),
            &[pair("was\n", "is\n")]
        );
    }

    /// C-quoted rename paths and lines resembling headers retain their exact file and line endings.
    #[test]
    fn a_quoted_rename_preserves_both_names_and_hunks() {
        let patch = concat!(
            "--- \"a/dir/old\\tname\"\n+++ \"b/dir/\\303\\251\"\n",
            "@@ -1 +1 @@\n--- old\r\n+++ new\n\\ No newline at end of file\n",
            "--- a/é\n+++ b/é\n@@ -1 +1 @@\n-x\n+y\n",
        );
        let diff = schema::Diff::patch(
            patch,
            vec![schema::DiffChange::move_file(
                "/w/dir/old\tname",
                "/w/dir/é",
            )],
        );
        let content = changes(&diff, Path::new("/w"));
        let [
            protocol::ToolCallContent::Content(summary),
            protocol::ToolCallContent::Diff(hunk),
        ] = content.as_slice()
        else {
            panic!("missing rename details")
        };
        assert_eq!(
            summary
                .meta
                .as_ref()
                .and_then(|meta| meta.get(CHANGE_PATHS)),
            Some(&serde_json::json!(["/w/dir/old\tname", "/w/dir/é"]))
        );
        assert_eq!(hunk.path, Path::new("/w/dir/é"));
        assert_eq!(hunk.old_text.as_deref(), Some("-- old\r\n"));
        assert_eq!(hunk.new_text, "++ new");
    }

    /// A binary deletion and a copy without text retain their operations without inventing empty files.
    #[test]
    fn changes_without_text_keep_their_operation() {
        let diff = schema::Diff::new(vec![
            schema::DiffChange::delete("/w/image").file_type(schema::DiffFileType::Binary),
            schema::DiffChange::copy("/w/a", "/w/b"),
        ]);
        let names: Vec<_> = changes(&diff, Path::new("/w"))
            .into_iter()
            .map(|part| {
                let protocol::ToolCallContent::Content(part) = part else {
                    panic!("unexpected diff")
                };
                let protocol::ContentBlock::Text(text) = part.content else {
                    panic!("missing summary")
                };
                (text.text, part.meta.unwrap().remove(CHANGE_PATHS).unwrap())
            })
            .collect();
        assert_eq!(
            names,
            [
                (
                    "Deleted /w/image (binary)".to_owned(),
                    serde_json::json!(["/w/image"])
                ),
                (
                    "Copied /w/a to /w/b".to_owned(),
                    serde_json::json!(["/w/b"])
                ),
            ]
        );
    }
}
