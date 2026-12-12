//! Memories through the binary.

use super::*;

// A memory saved in a chat is kept beside the chats, its file the person's
// alone, and the next chat in that folder opens its agent's first session
// with it, saying so; a memory of another folder is not given there.
#[cfg(unix)]
#[test]
fn a_memory_saved_in_one_chat_opens_the_next_in_its_folder() {
    use std::io::Write as _;
    use support::{Step, chunk, done, expect_all, opening, shell};
    let sandbox = Sandbox::new();
    let mut waits = opening();
    waits.push(Step::UntilInputCloses);
    let path = added_agent(&sandbox, &waits);
    let saved = typed(
        &sandbox,
        &["chat"],
        &path,
        b"/remember Tests run with make check\n",
    );
    assert!(saved.status.success(), "{}", stderr(&saved));
    assert!(
        stdout(&saved).contains(
            "(The developer saved memory #1 for this folder: Tests run with make check)\n"
        ),
        "{}",
        stdout(&saved)
    );
    let file = sandbox.telmoni_dir().join("memories.jsonl");
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Another folder's, as a chat there would have saved it.
    let elsewhere = serde_json::json!({ "memory": 2, "cwd": "/elsewhere",
        "fact": "Only elsewhere", "by": "developer" });
    let mut record = std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap();
    writeln!(record, "{elsewhere}").unwrap();

    let block = r"Memories the developer saved for this folder with Telmoni, newest first. Each holds for every agent working here:\n#1: Tests run with make check";
    let mut steps = opening();
    steps.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!(r#""text":"{block}""#),
            r#""text":"next""#,
        ]),
        shell(r#"case "$line" in *"Only elsewhere"*) exit 12;; esac"#),
        chunk("NEXT ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    support::plant_agent(&sandbox.root.join("bin").join("opencode"), &steps);
    let next = typed(&sandbox, &["chat"], &path, b"next\n");
    assert!(next.status.success(), "{}", stderr(&next));
    let said = stdout(&next);
    assert!(
        said.contains("(this folder's memories #1 went first: /memory shows them)\n"),
        "{said}"
    );
    assert!(said.contains("NEXT ANSWER"), "{said}");
}

// At a terminal a check shows the folder's memories at the head of what its
// agent would be sent, and sends them first.
#[cfg(target_os = "linux")]
#[test]
fn check_at_a_terminal_sends_the_folders_memories_first() {
    use support::{Step, chunk, done, opening, shell};
    let sandbox = Sandbox::new();
    says_two_uncommitted(&sandbox);
    let work = std::fs::canonicalize(sandbox.work()).unwrap();
    let memory = serde_json::json!({ "memory": 1, "cwd": work, "fact": "a.txt holds one word",
        "by": "developer" });
    let mut steps = opening();
    steps.extend([
        shell("IFS= read -r line || exit 7"),
        shell(
            r#"case "$line" in *'"text":"Memories the developer saved for this folder with Telmoni, newest first. Each holds for every agent working here:\n#1: a.txt holds one word\n\n(From Telmoni'*) ;; *) exit 26;; esac"#,
        ),
        chunk("All of it holds.\nCHECK: none\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    std::fs::write(
        sandbox.telmoni_dir().join("memories.jsonl"),
        format!("{memory}\n"),
    )
    .unwrap();
    let mut terminal = OnATerminal::running(&sandbox, &["check"], &path);
    terminal.until(b"Check with opencode");
    terminal.until(
        b"  | Memories the developer saved for this folder with Telmoni, newest first. Each \
          holds for every agent working here:",
    );
    terminal.until(b"  | #1: a.txt holds one word");
    terminal.until(b"  | (From Telmoni");
    terminal.until(b"? Start this check?");
    loop {
        terminal.keys(b"yes\n");
        let starting: &[u8] = b"(check \xc2\xb7 opencode \xc2\xb7 starting)";
        if terminal.until_one_of(&[starting, b"answer it again)"]) == 0 {
            break;
        }
    }
    let (status, written) = terminal.ended_with();
    let written = String::from_utf8_lossy(&written).replace("\r\n", "\n");
    assert!(
        written.contains("it found nothing to report in what differs from the last commit"),
        "{written}"
    );
    assert_eq!(status, Some(0));
}
