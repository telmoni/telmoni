//! A chat through the binary: held, ended, kept, reopened and handed over.

use super::*;

/// Verbose chat logs in either version exclude untrusted methods and their payloads.
#[cfg(unix)]
#[test]
fn first_and_second_version_verbose_logs_keep_inbound_messages_private() {
    use serde_json::json;
    use support::{Step, expect, expect_all, update};
    for version in [1, 2] {
        let sandbox = Sandbox::new();
        let mut steps = vec![
            expect(r#""protocolVersion":2"#),
            Step::Send(json!({"jsonrpc":"2.0","id":1,"result":if version == 1 {
                json!({"protocolVersion":1})
            } else {
                json!({"protocolVersion":2,"info":{"name":"fixture","version":"1"},"capabilities":{}})
            }})),
            expect(r#""method":"session/new""#),
            Step::Send(json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}})),
            expect(r#""method":"session/prompt""#),
        ];
        if version == 2 {
            steps.push(Step::Send(
                json!({"jsonrpc":"2.0","id":3,"result":{"messageId":"m1"}}),
            ));
        }
        steps.extend([
            Step::Send(json!({"jsonrpc":"2.0", "method":"_fixture-private-notice\u{001b}", "params":{"payload":"fixture-private-params"}})),
            Step::Send(json!({"jsonrpc":"2.0", "id":"opaque", "method":"_fixture-private-request\u{001b}", "params":{"sessionId":"s1","payload":"fixture-private-params"}})),
            expect_all(&[r#""id":"opaque""#, r#""code":-32601"#]),
            update("agent_message_chunk", json!({"messageId":"m1", "content":{"type":"text","text":"visible\u{001b} text"}})),
            if version == 1 { support::done(3, "end_turn") } else {
                update("state_update", json!({"state":"idle","stopReason":"end_turn"}))
            },
            Step::UntilInputCloses,
        ]);
        let path = added_agent(&sandbox, &steps);
        let out = typed(&sandbox, &["-v", "chat"], &path, b"hello\n");
        assert!(out.status.success(), "v{version}: {}", stderr(&out));
        assert!(stderr(&out).contains("to the agent"));
        assert!(stdout(&out).contains("visible text"));
        for channel in [stdout(&out), stderr(&out)] {
            assert!(
                !channel.contains("fixture-private") && !channel.contains('\u{001b}'),
                "{channel}"
            );
        }
    }
}

// `chat`, and `telmoni` with no command, start the first agent added with
// its arguments in the working directory, send what is typed and print what
// comes back; with no agent added, or one named that was not, they say how
// to add one.
#[cfg(unix)]
#[test]
fn chat_holds_a_chat_with_an_added_agent() {
    let sandbox = Sandbox::new();
    let none = sandbox.run(&["chat"], &[]);
    assert_eq!(none.status.code(), Some(1));
    assert!(
        stderr(&none).contains("no agent to chat with"),
        "{}",
        stderr(&none)
    );

    // The agent is started with the arguments its entry names.
    let mut steps = vec![support::shell("[ \"$1\" = acp ] || exit 8")];
    steps.extend(hello_agent());
    let path = added_agent(&sandbox, &steps);

    for args in [&["chat"][..], &[], &["chat", "--agent", "opencode"]] {
        let out = typed(&sandbox, args, &path, b"hello\n");
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        assert_eq!(stdout(&out), "Fake 1.0\nhi there\n", "{args:?}");
        assert_eq!(stderr(&out), "", "{args:?}");
    }

    let other = sandbox.run(&["chat", "--agent", "goose"], &[("PATH", &path)]);
    assert_eq!(other.status.code(), Some(1));
    assert!(
        stderr(&other).contains("`goose` is not one of your agents"),
        "{}",
        stderr(&other)
    );
    let gone = sandbox.run(&["chat"], &[]);
    assert_eq!(gone.status.code(), Some(1));
    assert!(
        stderr(&gone).contains("no longer found on this machine"),
        "{}",
        stderr(&gone)
    );
}

// An agent that dies during a chat ends it with exit 1 and what it had said.
#[cfg(unix)]
#[test]
fn chat_ends_when_its_agent_dies() {
    use support::{Step, chunk, expect, opening};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([expect(r#""text":"hello""#), chunk("half"), Step::Exit(3)]);
    let path = added_agent(&sandbox, &steps);
    let out = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout(&out), "Fake 1.0\nhalf\n");
    let said = stderr(&out);
    assert!(
        said.starts_with("the agent stopped: to see why, run it yourself: /")
            && said.ends_with("/bin/opencode acp\n"),
        "{said}"
    );
}

/// A watcher needs no runtime threads even under a restrictive runtime configuration.
#[cfg(unix)]
#[test]
fn the_watcher_runs_without_a_tokio_runtime() {
    let out = Sandbox::new().run(
        &["__watch", &u32::MAX.to_string()],
        &[("TOKIO_WORKER_THREADS", "0")],
    );
    assert!(out.status.success(), "{}", stderr(&out));
}

// A CLI killed outright leaves no agent behind: the process watching for it
// ends the agent's whole group, a child the agent started included, so the
// FIFO that child held open reads as ended.
#[cfg(unix)]
#[test]
fn a_killed_chat_leaves_no_agent_running() {
    use std::process::Stdio;
    use support::{Step, opening};
    let sandbox = Sandbox::new();
    let held_open = sandbox.root.join("held");
    support::fifo(&held_open);
    let mut steps = opening();
    steps.extend([Step::HoldOpen(held_open.clone()), Step::UntilInputCloses]);
    let path = added_agent(&sandbox, &steps);
    let mut chat = sandbox
        .command(&["chat"], &[("PATH", &path)])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Opening it returns once the agent's child holds the other end.
    let mut reader = std::fs::File::open(&held_open).unwrap();
    chat.kill().unwrap();
    chat.wait().unwrap();
    let mut rest = Vec::new();
    std::io::Read::read_to_end(&mut reader, &mut rest).unwrap();
}

// A byte typed that is no text does not end the chat: its line is sent with
// the byte replaced, and the next line after it.
#[cfg(unix)]
#[test]
fn chat_reads_past_a_byte_that_is_not_text() {
    use support::{Step, chunk, done, expect, opening};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([
        expect("\"text\":\"caf\u{fffd}\""),
        chunk("one"),
        done(3, "end_turn"),
        expect(r#""text":"next""#),
        chunk("two"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let out = typed(&sandbox, &["chat"], &path, b"caf\xe9\r\nnext\n");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), "Fake 1.0\none\ntwo\n");
}

/// Reads `from` until what has been read ends with `text`.
#[cfg(unix)]
fn read_until(from: &mut impl std::io::Read, text: &str) -> String {
    let mut read = Vec::new();
    let mut byte = [0u8; 1];
    while !read.ends_with(text.as_bytes()) {
        assert_eq!(
            from.read(&mut byte).unwrap(),
            1,
            "ended after {:?}",
            String::from_utf8_lossy(&read)
        );
        read.push(byte[0]);
    }
    String::from_utf8(read).unwrap()
}

// Ctrl-C during a turn stops the turn and leaves the chat open; a second,
// with no turn in hand, ends the chat with exit 0. The agent never gets the
// signal itself: it is told through the protocol.
#[cfg(unix)]
#[test]
fn an_interrupt_from_the_keyboard_stops_the_turn_then_the_chat() {
    use std::io::Write;
    use std::process::Stdio;
    use support::{Step, chunk, done, expect, opening};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"go""#),
        chunk("working\n"),
        expect(r#""method":"session/cancel""#),
        done(3, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut chat = sandbox
        .command(&["chat"], &[("PATH", &path)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut typed = chat.stdin.take().unwrap();
    let mut drawn = chat.stdout.take().unwrap();
    let interrupt = |chat: &std::process::Child| {
        let sent = Command::new("/bin/kill")
            .args(["-INT", &chat.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
    };
    typed.write_all(b"go\n").unwrap();
    read_until(&mut drawn, "working\n");
    interrupt(&chat);
    read_until(&mut drawn, "(stopped)\n");
    interrupt(&chat);
    assert_eq!(chat.wait().unwrap().code(), Some(0));
    drop(typed);
}

// A chat is recorded where its owner alone can read it; `resume` lists the
// ones held in this folder and reopens one, drawing its end and catching the
// agent up once the person has seen what it will be sent; `forget` deletes
// one, and takes nothing but a name `resume` gives.
#[cfg(unix)]
#[test]
fn a_chat_is_kept_reopened_and_forgotten() {
    use support::{Step, chunk, done, expect_all, opening};
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let first = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert!(first.status.success(), "{}", stderr(&first));

    let listed = sandbox.run(&["resume"], &[("PATH", &path)]);
    let listed = stdout(&listed);
    let mut rows = listed.lines();
    assert_eq!(rows.next(), Some("Chats held in this folder, newest first"));
    let row = rows.next().unwrap();
    let chat = row.split_whitespace().next().unwrap().to_owned();
    assert_eq!(row, format!("  {chat}  just now  1 message  Fake  hello"));
    let record = sandbox
        .telmoni_dir()
        .join("chats")
        .join(format!("{chat}.jsonl"));
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&record).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let mut again = opening();
    again.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            r"The developer's opening message:\nhello",
            r"Fake answered, in full:\nhi there",
            r#""text":"again""#,
        ]),
        chunk("back"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    support::plant_agent(&sandbox.root.join("bin").join("opencode"), &again);
    let reopened = typed(&sandbox, &["resume", &chat], &path, b"again\nyes\n");
    assert!(reopened.status.success(), "{}", stderr(&reopened));
    let drawn = stdout(&reopened);
    assert!(
        drawn.starts_with(
            "Fake 1.0\n(reopened: 2 turns before this; the last 2 follow)\n\
             > hello (to Fake)\n[Fake]\nhi there\n"
        ),
        "{drawn}"
    );
    assert!(drawn.contains("\n(Fake was sent "), "{drawn}");
    assert!(
        drawn.ends_with(" characters to catch it up)\nback\n"),
        "{drawn}"
    );
    let kept = std::fs::read_to_string(&record).unwrap();
    assert_eq!(kept.matches(r#""by":"#).count(), 4, "{kept}");

    let refused = sandbox.run(&["forget", "../config"], &[]);
    assert_eq!(refused.status.code(), Some(1));
    let forgot = sandbox.run(&["forget", &chat], &[]);
    assert!(forgot.status.success(), "{}", stderr(&forgot));
    assert!(!record.exists());
    let none = sandbox.run(&["resume"], &[]);
    assert_eq!(
        stdout(&none),
        "No chats held in this folder yet: telmoni chat starts one\n"
    );
}

// What a check sent the working agent is not listed among the messages the
// person typed: the record keeps it as sent for them, and told to each agent.
#[cfg(unix)]
#[test]
fn what_a_check_sent_is_not_counted_as_a_message_the_person_typed() {
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let first = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert!(first.status.success(), "{}", stderr(&first));
    let chats = std::fs::read_dir(sandbox.telmoni_dir().join("chats")).unwrap();
    let record = chats
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|kind| kind == "jsonl"))
        .unwrap();
    let mut rows = std::fs::read_to_string(&record).unwrap();
    let sent = serde_json::json!({ "by": "developer", "to": "opencode",
        "text": "Check by other: fix or answer its 1 finding",
        "told": "Fake was sent what other found in its check, to fix or answer" });
    rows.push_str(&format!("{sent}\n"));
    std::fs::write(&record, rows).unwrap();
    let listed = stdout(&sandbox.run(&["resume"], &[("PATH", &path)]));
    assert!(
        listed.contains("  just now  1 message  Fake  hello\n"),
        "{listed}"
    );
}

// A chat held in a Git checkout keeps snapshots of its files beside its
// record, its owner's alone: a turn's changes are shown from them, less what
// the person's own Git settings ignore, the chat reopened can still put them
// back, and forgetting it deletes them too.
#[cfg(unix)]
#[test]
fn a_chat_in_a_checkout_keeps_its_snapshots_until_it_is_forgotten() {
    use std::os::unix::fs::PermissionsExt;
    use support::{Step, done, expect, opening, shell};
    let sandbox = Sandbox::new();
    let made = Command::new("/usr/bin/git")
        .args(["init", "--quiet", "--initial-branch=main"])
        .current_dir(sandbox.work())
        .env_clear()
        .env("HOME", sandbox.home())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(made.status.success(), "{}", stderr(&made));
    let file = sandbox.work().join("a.txt");
    std::fs::write(&file, "one\n").unwrap();
    let ignored = sandbox.home().join("ignored");
    std::fs::write(&ignored, "*.mine\n").unwrap();
    std::fs::write(
        sandbox.home().join(".gitconfig"),
        format!("[core]\n\texcludesFile = {}\n", ignored.display()),
    )
    .unwrap();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"edit""#),
        shell("printf 'two\\n' >a.txt"),
        shell("printf 'mine\\n' >notes.mine"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let first = typed(&sandbox, &["chat"], &path, b"edit\n/changes\n");
    assert!(first.status.success(), "{}", stderr(&first));
    assert_eq!(
        stdout(&first),
        "Fake 1.0\n\
         Fake's turn (\"edit\") changed 1 file:\n\
         \x20 changed  a.txt  +1 -1\n\
         /changes <file> shows how one changed; /undo puts the turn's files back.\n"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "two\n");

    let chats = sandbox.telmoni_dir().join("chats");
    let mut kept: Vec<PathBuf> = std::fs::read_dir(&chats)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|kind| kind != "lock"))
        .collect();
    kept.sort();
    let [store, record] = kept.as_slice() else {
        panic!("{kept:?}");
    };
    assert_eq!(*store, record.with_extension("files"));
    let mode = std::fs::metadata(store).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    let chat = record.file_stem().unwrap().to_str().unwrap().to_owned();

    let mut again = opening();
    again.push(Step::UntilInputCloses);
    support::plant_agent(&sandbox.root.join("bin").join("opencode"), &again);
    let reopened = typed(&sandbox, &["resume", &chat], &path, b"/undo\nyes\n");
    assert!(reopened.status.success(), "{}", stderr(&reopened));
    let drawn = stdout(&reopened);
    assert!(
        drawn.ends_with(
            "To put back what Fake's turn (\"edit\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             (The developer undid Fake's turn (\"edit\") in the files, putting 1 file back as \
             before it: a.txt)\n\
             (/redo takes that back; each agent is told when it is next sent a message)\n"
        ),
        "{drawn}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\n");

    // Snapshots that cannot be deleted leave the chat to be forgotten again.
    let lock = |mode: u32| {
        std::fs::set_permissions(store, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    lock(0o500);
    if std::fs::write(store.join("probe"), "").is_err() {
        let kept = sandbox.run(&["forget", &chat], &[]);
        assert_eq!(kept.status.code(), Some(1));
        let why = stderr(&kept);
        assert!(
            why.contains(&format!("deleting {}: ", store.display())),
            "{why}"
        );
        assert!(record.exists() && store.exists());
    }
    lock(0o700);
    let forgot = sandbox.run(&["forget", &chat], &[]);
    assert!(forgot.status.success(), "{}", stderr(&forgot));
    assert!(!record.exists() && !store.exists());
}

/// `/exit` from a script ends the chat there and well: a line after it is never sent.
#[cfg(unix)]
#[test]
fn exit_ends_a_piped_chat_and_sends_nothing_after_it() {
    use support::{Step, chunk, done, expect};
    let sandbox = Sandbox::new();
    let mut steps = hello_agent();
    steps.pop();
    steps.extend([
        expect(r#""text":"hello""#),
        chunk("hi again"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let ended = typed(&sandbox, &["chat"], &path, b"hello\n/exit\nhello\n");
    assert!(ended.status.success(), "{}", stderr(&ended));
    let out = stdout(&ended);
    assert!(
        out.contains("hi there") && !out.contains("hi again"),
        "{out}"
    );
}

#[cfg(unix)]
#[test]
fn an_open_chat_has_one_writer_and_reopens_only_in_its_own_folder() {
    use std::process::Stdio;
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let mut child = sandbox
        .command(&["chat"], &[("PATH", &path)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    read_until(child.stdout.as_mut().unwrap(), "Fake 1.0\n");
    let listed = stdout(&sandbox.run(&["resume"], &[]));
    let chat = listed
        .lines()
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    for command in ["resume", "forget"] {
        let refused = sandbox.run(&[command, chat], &[("PATH", &path)]);
        assert!(!refused.status.success());
        assert!(
            stderr(&refused).contains("chat is already open"),
            "{}",
            stderr(&refused)
        );
    }
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    let refused = sandbox
        .command(&["resume", chat], &[("PATH", &path)])
        .current_dir(sandbox.home())
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("folder where it started"),
        "{}",
        stderr(&refused)
    );
    assert!(sandbox.run(&["forget", chat], &[]).status.success());
}

/// A chat that reopens only in its own folder is forgotten from any folder, with all it keeps.
#[cfg(unix)]
#[test]
fn forget_deletes_a_chat_started_in_another_folder() {
    let sandbox = Sandbox::new();
    let chats = sandbox.telmoni_dir().join("chats");
    std::fs::create_dir_all(chats.join("1-2.runs").join("1")).unwrap();
    std::fs::create_dir_all(chats.join("1-2.files")).unwrap();
    let opening = serde_json::json!({ "started": 1, "cwd": sandbox.work() });
    std::fs::write(chats.join("1-2.jsonl"), format!("{opening}\n")).unwrap();
    let elsewhere = |command| {
        sandbox
            .command(&[command, "1-2"], &[])
            .current_dir(sandbox.home())
            .output()
            .unwrap()
    };
    let refused = elsewhere("resume");
    assert!(
        stderr(&refused).contains("folder where it started"),
        "{}",
        stderr(&refused)
    );
    let forgot = elsewhere("forget");
    assert!(forgot.status.success(), "{}", stderr(&forgot));
    assert!(std::fs::read_dir(&chats).unwrap().next().is_none());
}

/// Reopening twice after a crash sends nothing until the saved prompt is reviewed and approved.
#[cfg(unix)]
#[test]
fn an_interrupted_handoff_needs_a_fresh_yes_before_a_retry() {
    use std::io::Write;
    use std::process::Stdio;
    use support::{Step, chunk, done, expect_all, opening, shell};
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let first = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert!(first.status.success(), "{}", stderr(&first));
    let folder = sandbox.telmoni_dir().join("chats");
    let record = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|e| e == "jsonl"))
        .unwrap();
    let chat = record.file_stem().unwrap().to_str().unwrap();
    let received = sandbox.work().join("received");
    let agent = sandbox.root.join("bin").join("opencode");
    let receive = || {
        let mut steps = opening();
        steps.extend([
            expect_all(&[
                r#""method":"session/prompt""#,
                "hi there",
                r#""text":"again""#,
            ]),
            shell("printf 'received\\n' >> received"),
            chunk("recipient has the prompt\n"),
        ]);
        steps
    };
    let mut interrupted = receive();
    interrupted.push(Step::UntilInputCloses);
    support::plant_agent(&agent, &interrupted);
    let mut child = sandbox
        .command(&["resume", chat], &[("PATH", &path)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"again\nyes\n")
        .unwrap();
    read_until(child.stdout.as_mut().unwrap(), "recipient has the prompt\n");
    child.kill().unwrap();
    child.wait().unwrap();
    // A partially written acknowledgement has no evidentiary value.
    std::fs::OpenOptions::new()
        .append(true)
        .open(&record)
        .unwrap()
        .write_all(b"{\"change\":1,\"stage\":\"received\",\"cut\":\"\xf0")
        .unwrap();
    for _ in 0..2 {
        let resumed = typed(&sandbox, &["resume", chat], &path, b"");
        assert!(resumed.status.success(), "{}", stderr(&resumed));
        assert!(
            stdout(&resumed).contains("delivery unknown"),
            "{}",
            stdout(&resumed)
        );
        assert_eq!(std::fs::read_to_string(&received).unwrap(), "received\n");
    }
    let declined = typed(
        &sandbox,
        &["resume", chat],
        &path,
        b"/retry\nno\n/handoff\n",
    );
    let output = stdout(&declined);
    assert!(declined.status.success(), "{}", stderr(&declined));
    assert!(output.contains("retry cancelled"), "{output}");
    assert!(
        output
            .split("retry cancelled")
            .last()
            .unwrap()
            .contains("delivery unknown"),
        "{output}"
    );
    assert_eq!(std::fs::read_to_string(&received).unwrap(), "received\n");
    let mut finished = receive();
    finished.extend([done(3, "end_turn"), Step::UntilInputCloses]);
    support::plant_agent(&agent, &finished);
    let retry = typed(&sandbox, &["resume", chat], &path, b"/retry\nyes\n");
    assert!(retry.status.success(), "{}", stderr(&retry));
    assert!(
        stdout(&retry).contains("Saved message:\n  | again"),
        "{}",
        stdout(&retry)
    );
    let settled = typed(&sandbox, &["resume", chat], &path, b"/retry\n");
    assert!(settled.status.success(), "{}", stderr(&settled));
    assert!(
        stdout(&settled).contains("no interrupted handoff to retry"),
        "{}",
        stdout(&settled)
    );
    assert_eq!(
        std::fs::read_to_string(&received).unwrap(),
        "received\nreceived\n"
    );
}

/// The journal chooses who reopens the chat without replaying a prompt at any boundary.
#[cfg(unix)]
#[test]
fn a_handoff_recovers_its_last_confirmed_agent() {
    use support::{Step, opening, opening_as, shell};
    let sandbox = Sandbox::new();
    let listener = |mut steps: Vec<Step>| {
        steps.push(shell(
            "while IFS= read -r line; do printf '%s\\n' \"$line\" >> unexpected; done",
        ));
        steps
    };
    let path = added_agent(&sandbox, &listener(opening()));
    let target = sandbox.root.join("other");
    support::plant_agent(
        &target,
        &listener(opening_as("Other", serde_json::Value::Null)),
    );
    let added = sandbox.run(
        &[
            "agent",
            "add",
            "other",
            "--command",
            target.to_str().unwrap(),
        ],
        &[("PATH", &path)],
    );
    assert!(added.status.success(), "{}", stderr(&added));
    let dir = sandbox.telmoni_dir().join("chats");
    std::fs::create_dir_all(&dir).unwrap();
    for (i, (stage, selected, text)) in [
        ("prepared", "Fake", "sending never started"),
        ("approved", "Fake", "sending never started"),
        ("sending", "Fake", "delivery unknown"),
        ("received", "Other", "receiving agent answered"),
        ("rejected", "Fake", "returned an error"),
        ("declined", "Fake", "nothing was sent"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("1-{i}");
        let working = if stage == "received" {
            "other"
        } else {
            "opencode"
        };
        let opening = serde_json::json!({"started":1,"cwd":sandbox.work()});
        let prepared = serde_json::json!({"working":"opencode","handoff":{
            "id":1,"stage":"prepared","sender":"opencode","recipient":"other",
            "sender_session":"a","recipient_session":"b","message":"review","context":"saved context"
        }});
        let mark = serde_json::json!({"change":1,"working":working,"stage":stage});
        std::fs::write(
            dir.join(format!("{id}.jsonl")),
            format!("{opening}\n{prepared}\n{mark}\n"),
        )
        .unwrap();
        for _ in 0..2 {
            let reopened = typed(&sandbox, &["resume", &id], &path, b"/handoff\n");
            assert!(reopened.status.success(), "{}", stderr(&reopened));
            let shown = stdout(&reopened);
            assert!(shown.starts_with(&format!("{selected} 1.0\n")), "{shown}");
            assert!(shown.contains(text), "{shown}");
            assert!(
                shown.contains("Saved context:\n  | saved context"),
                "{shown}"
            );
            assert!(shown.contains("Saved message:\n  | review"), "{shown}");
        }
    }
    let mut watched = vec![shell("printf seen > retry-start")];
    watched.extend(listener(opening_as("Other", serde_json::Value::Null)));
    support::plant_agent(&target, &watched);
    let declined = typed(&sandbox, &["resume", "1-2"], &path, b"/retry\nno\n");
    assert!(declined.status.success(), "{}", stderr(&declined));
    assert!(
        stdout(&declined).contains("retry cancelled"),
        "{}",
        stdout(&declined)
    );
    assert!(!sandbox.work().join("retry-start").exists());
    let removed = sandbox.run(&["agent", "remove", "opencode"], &[("PATH", &path)]);
    assert!(removed.status.success(), "{}", stderr(&removed));
    let mut unexpected = vec![shell("printf seen > unexpected-start")];
    unexpected.extend(listener(opening()));
    support::plant_agent(&sandbox.root.join("bin").join("opencode"), &unexpected);
    let opening = serde_json::json!({"started":2,"cwd":sandbox.work()});
    let prepared = serde_json::json!({"working":"other","handoff":{
        "id":1,"stage":"prepared","sender":"other","recipient":"opencode",
        "sender_session":"c","recipient_session":"d","message":"review"
    }});
    let sending = serde_json::json!({"change":1,"working":"other","stage":"sending"});
    std::fs::write(
        dir.join("2-1.jsonl"),
        format!("{opening}\n{prepared}\n{sending}\n"),
    )
    .unwrap();
    let refused = typed(&sandbox, &["resume", "2-1"], &path, b"/retry\n");
    assert!(refused.status.success(), "{}", stderr(&refused));
    assert!(
        stdout(&refused).contains("saved recipient `opencode` is unavailable"),
        "{}",
        stdout(&refused)
    );
    assert!(!sandbox.work().join("unexpected-start").exists());
    assert!(!sandbox.work().join("unexpected").exists());
}

#[cfg(unix)]
#[test]
fn reopening_before_any_turn_keeps_the_chosen_writer() {
    use support::{Step, opening_as};
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let other = sandbox.root.join("other");
    let mut steps = opening_as("Second", serde_json::Value::Null);
    steps.push(Step::UntilInputCloses);
    support::plant_agent(&other, &steps);
    let added = sandbox.run(
        &[
            "agent",
            "add",
            "second",
            "--command",
            other.to_str().unwrap(),
        ],
        &[("PATH", &path)],
    );
    assert!(added.status.success(), "{}", stderr(&added));
    let opened = typed(&sandbox, &["chat", "--agent", "second"], &path, b"/runs\n");
    assert!(opened.status.success(), "{}", stderr(&opened));
    let listed = stdout(&sandbox.run(&["resume"], &[]));
    let id = listed
        .lines()
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let reopened = typed(&sandbox, &["resume", id], &path, b"/runs\n");
    assert!(reopened.status.success(), "{}", stderr(&reopened));
    assert!(
        stdout(&reopened).contains("Writer · Second"),
        "{}",
        stdout(&reopened)
    );
}

// A chat that cannot write to its agent fails: only its own output going unread ends it quietly.
#[cfg(unix)]
#[test]
fn chat_fails_when_its_agent_takes_no_more() {
    let sandbox = Sandbox::new();
    let mut steps = support::opening();
    let opened = steps.pop().unwrap();
    // It reads no more, and only then says its session is open.
    steps.extend([support::shell("exec 0<&-"), opened]);
    let path = added_agent(&sandbox, &steps);
    let out = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let said = stderr(&out);
    assert!(
        said.starts_with("the agent stopped: to see why, run it yourself: /")
            && said.ends_with("/bin/opencode acp\n"),
        "{said}"
    );
}

// A chat whose lock cannot be taken names the file and why, and starts no agent.
#[cfg(unix)]
#[test]
fn a_chat_that_cannot_take_its_lock_says_which_and_why() {
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    // A file where the chats' folder would be made.
    std::fs::write(sandbox.telmoni_dir().join("chats"), b"").unwrap();
    let out = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stdout(&out), "");
    let said = stderr(&out);
    assert!(
        said.starts_with("the chat's lock /")
            && said.contains("/chats/")
            && said.contains(".lock could not be taken: "),
        "{said}"
    );
}

// A record that stops taking writes is said once, and the chat goes on unrecorded.
#[cfg(target_os = "linux")]
#[test]
fn a_chat_whose_record_stops_taking_writes_says_so_once() {
    use std::io::Write;
    use std::process::Stdio;
    use support::{Step, chunk, done, expect, opening, shell};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    for turn in 0..12 {
        steps.push(expect(r#""text":"hello""#));
        // Limit only this chat between prompts so LLVM can save its profile.
        match turn {
            0 => steps.push(shell(
                r#"soft=$(/usr/bin/prlimit --pid "$PPID" --fsize --raw --noheadings --output SOFT) || exit 8
restore() { /usr/bin/prlimit --pid "$PPID" --fsize="$soft:"; }
trap restore EXIT
/usr/bin/prlimit --pid "$PPID" --fsize=0: || exit 8"#,
            )),
            1 => steps.push(shell("restore || exit 8; trap - EXIT")),
            _ => {}
        }
        steps.extend([chunk("hi there"), done(3 + turn, "end_turn")]);
    }
    steps.push(Step::UntilInputCloses);
    let path = added_agent(&sandbox, &steps);
    let mut child = Command::new("/bin/sh")
        .args(["-c", "trap '' XFSZ; exec \"$0\" chat"])
        .arg(env!("CARGO_BIN_EXE_telmoni"))
        .current_dir(sandbox.work())
        .env_clear()
        .envs(profile())
        .env("HOME", sandbox.home())
        .env("PATH", &path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = b"hello\n".repeat(12);
    child.stdin.take().unwrap().write_all(&lines).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let said = stdout(&out);
    let told = said.matches("(this chat is no longer recorded: ").count();
    assert_eq!(told, 1, "{said}");
    assert_eq!(said.matches("hi there").count(), 12, "{said}");
}
