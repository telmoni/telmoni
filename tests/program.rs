//! `telmoni chat`, `resume`, `forget` and `agent`, run as a person runs them:
//! what the program reads, where its files land and what it prints.
//!
//! ⚠ Each run gets a home and a working directory of its own under the
//! system's temporary directory and an environment holding nothing but that
//! home: the person's settings, sign-ins and agents never reach it.

#![cfg(unix)]

mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static RUN: AtomicU64 = AtomicU64::new(1);

/// How long what is to come is waited for: far longer than any of it takes.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);

/// A home directory and a working directory of the test's own.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let n = RUN.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("telmoni-chat-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::create_dir_all(root.join("work")).unwrap();
        Self { root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    /// Where the program keeps its files under this home.
    fn telmoni_dir(&self) -> PathBuf {
        self.home().join(".config").join("telmoni")
    }

    /// Makes the working directory a Git checkout of its own.
    fn checkout(&self) {
        let made = Command::new("/usr/bin/git")
            .args(["init", "--quiet", "--initial-branch=main"])
            .current_dir(self.work())
            .env_clear()
            .env("HOME", self.home())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(made.status.success(), "{}", stderr(&made));
    }

    /// The name of the one chat held so far.
    fn held(&self) -> String {
        let listed = stdout(&self.run(&["resume"], &[]));
        let row = listed.lines().nth(1).unwrap_or_else(|| panic!("{listed}"));
        row.split_whitespace().next().unwrap().to_owned()
    }

    /// `telmoni <args>` with `HOME` and `env` as its whole environment, and
    /// nothing on standard input.
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        typed_to(self.command(args, env), b"")
    }

    fn command(&self, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_telmoni"));
        command
            .args(args)
            .current_dir(self.work())
            .env_clear()
            .env("HOME", self.home())
            .envs(env.iter().copied());
        command
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A stand-in agent planted as `opencode` on a `PATH` of the sandbox's own,
/// and added; returns that `PATH`.
fn added_agent(sandbox: &Sandbox, steps: &[support::Step]) -> String {
    let bin = sandbox.root.join("bin");
    support::plant_agent(&bin.join("opencode"), steps);
    let path = bin.to_str().unwrap().to_owned();
    let added = sandbox.run(&["agent", "add", "opencode"], &[("PATH", &path)]);
    assert!(added.status.success(), "{}", stderr(&added));
    path
}

/// A stand-in that answers `hello` with `hi there`, once.
fn hello_agent() -> Vec<support::Step> {
    use support::{Step, chunk, done, expect, opening};
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"hello""#),
        chunk("hi there"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    steps
}

/// `telmoni <args>` with `typed` as its whole input.
fn typed(sandbox: &Sandbox, args: &[&str], path: &str, typed: &[u8]) -> Output {
    typed_to(sandbox.command(args, &[("PATH", path)]), typed)
}

/// What `command` did with `typed` as its whole input.
fn typed_to(mut command: Command, typed: &[u8]) -> Output {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A CLI that ends before it reads its input has closed the pipe.
    match child.stdin.take().unwrap().write_all(typed) {
        Err(gone) if gone.kind() == std::io::ErrorKind::BrokenPipe => {}
        written => written.unwrap(),
    }
    output_of(child)
}

/// What a chat whose agent stopped once it had opened says of that, but for
/// the command line it ends with, and the chat it says can be reopened.
fn stopped_and_kept(said: &str) -> String {
    let before = "telmoni: the agent stopped. telmoni resume ";
    let rest = said
        .strip_prefix(before)
        .unwrap_or_else(|| panic!("{said}"));
    let (chat, rest) = rest.split_once(' ').unwrap();
    assert!(
        rest.starts_with("reopens the chat. To see why it stopped, run it yourself: /")
            && rest.ends_with("/bin/opencode acp\n"),
        "{said}"
    );
    chat.to_owned()
}

// An agent that dies during a chat ends it with exit 1 and what it had said,
// and with how to come back to it.
#[test]
fn chat_ends_when_its_agent_dies() {
    use support::{Step, chunk, expect, opening};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([expect(r#""text":"hello""#), chunk("half"), Step::Exit(3)]);
    let path = added_agent(&sandbox, &steps);
    let out = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stdout(&out),
        "Fake 1.0\nhalf\n(this turn did not finish: the agent stopped)\n"
    );
    let chat = stopped_and_kept(&stderr(&out));
    support::plant_agent(&sandbox.root.join("bin/opencode"), &support::opening());
    let back = typed(&sandbox, &["resume", &chat], &path, b"");
    assert!(back.status.success(), "{}", stderr(&back));
    assert!(
        stdout(&back).contains("> hello (to Fake)\n[Fake]\nhalf\n"),
        "{}",
        stdout(&back)
    );
}

// A CLI killed outright leaves no agent behind: the process watching for it
// ends the agent's whole group, a child the agent started included, so the
// FIFO that child held open reads as ended.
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

/// What the screen draws until all of `parts` were in it, to the end of that
/// frame. ⚠ Only what changed is drawn: which of them comes first, and whether in
/// one frame, depends on how fast all this goes.
#[cfg(target_os = "linux")]
fn drawn_until(screen: &impl std::os::fd::AsFd, parts: &[&str]) -> String {
    let mut drawn = String::new();
    while !parts.iter().all(|part| drawn.contains(part)) {
        drawn.push_str(&next_frame(screen, &drawn));
    }
    drawn
}

/// The frame behind what was `drawn`, each folded line in it in one piece. ⚠ Where
/// a line folds depends on how long the folder's name is, and the number of the
/// process in that is shorter on a machine that has just started, as in CI.
#[cfg(target_os = "linux")]
fn next_frame(screen: &impl std::os::fd::AsFd, drawn: &str) -> String {
    let frame = read_after(drawn, screen, "\x1b[?2026l").replace("\\\x1b[0m\x1b[K", "\\\x1b[K");
    let mut rows = frame.split("\\\x1b[K");
    let first = rows.next().unwrap().to_owned();
    rows.fold(first, |whole, row| match row.split_once("    ") {
        // Its place and its colour stand before the margin.
        Some((place, rest)) if !place.contains(' ') => whole + rest,
        _ => whole + row,
    })
}

/// Reads `from` until what has been read ends with `text`, and fails where
/// that has not come in `PATIENCE`.
fn read_until(from: &impl std::os::fd::AsFd, text: &str) -> String {
    read_after("", from, text)
}

/// [`read_until`], which tells of what came `before` too where it fails.
fn read_after(before: &str, from: &impl std::os::fd::AsFd, text: &str) -> String {
    use std::io::Read;
    let same = from.as_fd().try_clone_to_owned().unwrap();
    let wanted = text.to_owned();
    let (sender, bytes) = std::sync::mpsc::channel();
    // Only this thread is left waiting for what never comes.
    std::thread::spawn(move || {
        let (mut from, mut read) = (std::fs::File::from(same), Vec::new());
        // One at a time: what comes behind them is for the next call.
        let mut byte = [0];
        while from.read_exact(&mut byte).is_ok() {
            read.extend(byte);
            if sender.send(byte).is_err() || read.ends_with(wanted.as_bytes()) {
                break;
            }
        }
    });
    let mut read = Vec::new();
    let until = std::time::Instant::now() + PATIENCE;
    while !read.ends_with(text.as_bytes()) {
        let left = until.saturating_duration_since(std::time::Instant::now());
        match bytes.recv_timeout(left) {
            Ok(byte) => read.extend(byte),
            Err(why) => panic!(
                "no {text:?} ({why}) after {:?}",
                before.to_owned() + &String::from_utf8_lossy(&read)
            ),
        }
    }
    String::from_utf8(read).unwrap()
}

/// How `child` ended and what it had printed. One still running after
/// `PATIENCE` is killed, and that is a failure.
fn output_of(child: std::process::Child) -> Output {
    let process = child.id().to_string();
    let (sender, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(child.wait_with_output()));
    if let Ok(output) = ended.recv_timeout(PATIENCE) {
        return output.unwrap();
    }
    let killed = Command::new("/bin/kill").args(["-9", &process]).status();
    assert!(killed.unwrap().success());
    let output = ended.recv_timeout(PATIENCE).unwrap().unwrap();
    panic!("never ended: {}{}", stdout(&output), stderr(&output));
}

// An agent no scan finds is added by naming its command: it is listed as
// the person's own, chatted with, and gone from the file when removed. A
// path that is relative or runs nothing, and an id that is no slug, are
// refused.
#[test]
fn an_agent_no_scan_finds_is_added_by_its_command() {
    use support::{Step, chunk, done, expect, opening};
    let sandbox = Sandbox::new();
    let program = sandbox.root.join("elsewhere").join("my-agent");
    let mut steps = vec![support::shell("[ \"$1\" = --stdio ] || exit 8")];
    steps.extend(opening());
    steps.extend([
        expect(r#""text":"hello""#),
        chunk("hi"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    support::plant_agent(&program, &steps);
    let program = program.to_str().unwrap();

    for (args, why) in [
        (
            vec!["agent", "add", "mine", "--command", "my-agent"],
            "--command takes an absolute path",
        ),
        (
            vec!["agent", "add", "mine", "--command", "/nowhere/agent"],
            "is not a program this machine can run",
        ),
        (
            vec!["agent", "add", "My Agent", "--command", program],
            "an agent's id is lowercase letters",
        ),
    ] {
        let refused = sandbox.run(&args, &[]);
        assert_eq!(refused.status.code(), Some(1), "{args:?}");
        assert!(
            stderr(&refused).contains(why),
            "{args:?}: {}",
            stderr(&refused)
        );
    }
    let added = sandbox.run(
        &[
            "agent",
            "add",
            "mine",
            "--command",
            program,
            "--",
            "--stdio",
        ],
        &[],
    );
    assert_eq!(stdout(&added), "✓ Added mine\n", "{}", stderr(&added));
    let listed = stdout(&sandbox.run(&["agent", "list"], &[]));
    assert!(
        listed.contains("  mine  mine  1.0  sign-in unknown  you  ")
            && listed.contains("/my-agent --stdio\n"),
        "{listed}"
    );
    let scanned = stdout(&sandbox.run(&["agent", "scan"], &[]));
    assert!(
        scanned.contains("  mine  mine    added  you  "),
        "{scanned}"
    );

    let out = typed(&sandbox, &["chat"], "", b"hello\n");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), "Fake 1.0\nhi\n");

    assert!(
        sandbox
            .run(&["agent", "remove", "mine"], &[])
            .status
            .success()
    );
    let saved: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(sandbox.telmoni_dir().join("config.json")).unwrap(),
    )
    .unwrap();
    assert!(
        saved.get("agents").is_none() && saved.get("agent_commands").is_none(),
        "{saved}"
    );

    // Without a command, only a terminal gets the chat.
    let help = sandbox.run(&[], &[]);
    assert_eq!(help.status.code(), Some(2));
    assert!(stderr(&help).contains("Usage: telmoni"), "{help:?}");
    let none = stderr(&sandbox.run(&["chat"], &[]));
    assert!(none.contains("telmoni agent registry"), "{none}");
    let bin = sandbox.root.join("bin");
    support::plant_agent(&bin.join("opencode"), &[]);
    let found = stderr(&sandbox.run(&["chat"], &[("PATH", bin.to_str().unwrap())]));
    assert!(
        found.contains("telmoni agent add opencode, then run telmoni chat"),
        "{found}"
    );
    let path = added_agent(&sandbox, &hello_agent());
    let cmd = sandbox.command(&[], &[("PATH", &path), ("TELMONI_HOST", "example.invalid")]);
    let help = typed_to(cmd, b"hello\n");
    assert_eq!(help.status.code(), Some(2), "{help:?}");
    assert!(stderr(&help).contains("Usage: telmoni") && help.stdout.is_empty());
}

#[test]
fn a_v2_agent_without_sessions_is_listed_with_the_negotiated_version_and_problem() {
    use serde_json::json;
    use support::{Step, expect};
    let sandbox = Sandbox::new();
    let path = added_agent(
        &sandbox,
        &[
            expect(r#""protocolVersion":2"#),
            Step::Send(json!({"jsonrpc":"2.0","id":1,"result":{
                "protocolVersion":2,"info":{"name":"No sessions","version":"1.1"},
                "capabilities":{"auth":{"status":{}}}
            }})),
            expect(r#""method":"auth/status""#),
            Step::Send(json!({"jsonrpc":"2.0","id":2,"result":{"state":"not_required"}})),
            Step::UntilInputCloses,
        ],
    );
    let env = [("PATH", path.as_str()), ("TELMONI_ACP_V2", "1")];
    let out = sandbox.run(&["agent", "list", "--json"], &env);
    assert!(out.status.success(), "{}", stderr(&out));
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let agent = &data["agents"][0];
    assert_eq!(agent["protocolVersion"], 2);
    assert_eq!(agent["signIn"], "notNeeded");
    assert_eq!(agent["capabilities"]["sessions"], false);
    assert_eq!(agent["capabilities"]["resumeSession"], false);
    assert_eq!(agent["capabilities"]["authStatus"], true);
    assert_eq!(agent["problem"], "the agent does not support ACP sessions");
    assert_eq!(agent["modelsProblem"], agent["problem"]);
    assert_eq!(agent["modesProblem"], agent["problem"]);
    let listed = stdout(&sandbox.run(&["agent", "list"], &env));
    assert!(
        listed.contains("not usable") && listed.contains("does not support ACP sessions"),
        "{listed}"
    );
}

// A chat is recorded where its owner alone can read it; `resume` lists the
// ones held in this folder and reopens one, drawing its end and catching the
// agent up once the person has seen what it will be sent; `forget` deletes
// one, and takes nothing but a name `resume` gives.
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
            r"The task, as the developer first put it:\nhello",
            r"Fake answered, in full:\n> hi there",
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
            "Fake 1.0\n(reopened: 1 message before this, and what came of them follows)\n\
             > hello (to Fake)\n[Fake]\nhi there\n"
        ),
        "{drawn}"
    );
    assert!(drawn.contains("\n(Fake was sent "), "{drawn}");
    assert!(
        drawn.ends_with(" characters to catch it up)\nback\n"),
        "{drawn}"
    );
    // What it is asked, and what that is about, is no part of the chat.
    assert!(!drawn.contains("? Send"), "{drawn}");
    let asked = stderr(&reopened);
    assert!(
        asked.starts_with("Before your message, Fake would be sent this to catch it up:\n  | "),
        "{asked}"
    );
    assert!(
        asked.ends_with(
            "\nYour message:\n  | again\n\
             ? Send it to Fake? yes sends it with your message; edit lets you change it first; \
             no sends nothing\n"
        ),
        "{asked}"
    );
    let kept = std::fs::read_to_string(&record).unwrap();
    assert_eq!(kept.matches(r#""by":"#).count(), 4, "{kept}");

    // What is no chat's name leads nowhere, whatever is there.
    let outside = sandbox.telmoni_dir().join("other.jsonl");
    std::fs::copy(&record, &outside).unwrap();
    for command in ["forget", "resume"] {
        let refused = sandbox.run(&[command, "../other"], &[("PATH", &path)]);
        assert_eq!(refused.status.code(), Some(1), "{command}");
        assert_eq!(
            stderr(&refused),
            "telmoni: a chat is named by digits and a hyphen, as telmoni resume lists it\n"
        );
    }
    assert!(outside.exists());
    // Nor is anything left of it where its agent could read it.
    let copy = sandbox
        .telmoni_dir()
        .join(format!("shared/opencode/{chat}.md"));
    assert!(std::fs::read_to_string(&copy).unwrap().contains("hi there"));
    // A hand-over given to be edited, and what was only begun to be written as
    // the program was cut short, hold what was said too.
    let beside = ["handover.md", "handover.new"].map(|ending| record.with_extension(ending));
    let left = [&copy.with_extension("new"), &beside[0], &beside[1]];
    for left in left {
        std::fs::write(left, "hi there").unwrap();
    }
    let forgot = sandbox.run(&["forget", &chat], &[]);
    assert!(forgot.status.success(), "{}", stderr(&forgot));
    assert!(!record.exists() && !copy.exists());
    assert!(left.iter().all(|left| !left.exists()), "{left:?}");
    let none = sandbox.run(&["resume"], &[]);
    assert_eq!(
        stdout(&none),
        "No chats held in this folder yet: telmoni chat starts one\n"
    );
}

/// A chat kept as the program of that day wrote it, in the folder that the
/// sandbox works in. ⚠ Nobody writes one by hand, or changes it: it stands for
/// the chats that people have.
const KEPT_BEFORE: &str = include_str!("records/2026-12-30.jsonl");

/// Puts the record `kept` where the program looks for its chats, as the chat
/// `name`; returns its path.
fn plant_chat(sandbox: &Sandbox, name: &str, kept: &str) -> PathBuf {
    let chats = sandbox.telmoni_dir().join("chats");
    std::fs::create_dir_all(&chats).unwrap();
    let record = chats.join(name).with_extension("jsonl");
    let work = sandbox.work().canonicalize().unwrap();
    let kept = kept.replace("/project", work.to_str().unwrap());
    std::fs::write(&record, kept).unwrap();
    record
}

// A chat that an earlier version kept is listed, searched and opened again, and
// an agent is told all of it. What was kept is added to and not changed.
#[test]
fn a_chat_an_earlier_version_kept_is_opened_again() {
    use support::{opening_as, prompts};
    let sandbox = Sandbox::new();
    let record = plant_chat(&sandbox, "1798625825-1", KEPT_BEFORE);
    let before = std::fs::read_to_string(&record).unwrap();
    let sent = sandbox.root.join("to-one");
    let one = answering(&sent, opening_as("One", serde_json::Value::Null), &["yes"]);
    let path = added_agent(&sandbox, &hello_agent());
    another_agent(&sandbox, &path, "one", &one);

    let listed = stdout(&sandbox.run(&["resume"], &[]));
    assert!(
        listed.contains("1798625825-1  ") && listed.contains("  4 messages  One, Two  plan an ex"),
        "{listed}"
    );
    let found = stdout(&sandbox.run(&["search", "CREATED"], &[]));
    assert!(
        found.contains("    #2 One: The columns, in order: 1. id"),
        "{found}"
    );

    let opened = typed(
        &sandbox,
        &["resume", "1798625825-1", "--agent", "one"],
        &path,
        b"/undo\nno\ngo on\nyes\n",
    );
    assert!(opened.status.success(), "{}", stderr(&opened));
    let sent = prompts(&sent);
    assert_eq!(sent.len(), 1, "{}", stderr(&opened));
    let [told, message] = &sent[0][..] else {
        panic!("{sent:?}");
    };
    assert_eq!(message, "go on");
    for said in [
        "- #1 The developer, to One: plan an export\n- #2 One answered, in full:\n> The columns, in \
         order:\n> \n> 1. id\n",
        "- #3 The developer, to Two: implement it\n- #4 Two answered, in full:\n> Added the export",
        "- #7 The developer undid Two's turn (\"cosmetic change\") in the files",
        "- #10 Two answered, in full:\n> Two heard: what now\n",
    ] {
        assert!(told.contains(said), "{said}\n{told}");
    }
    let after = std::fs::read_to_string(&record).unwrap();
    assert!(after.starts_with(&before) && after.len() > before.len());
}

/// One in which all that a chat keeps was used: notes, corrections and a pin,
/// messages kept from an agent, a reviewer, and a hand-over that came to nothing.
const KEPT_WHOLE: &str = include_str!("records/2026-12-31.jsonl");

// What stands, what is kept from whom and who reviews count in it as they did.
#[test]
fn what_an_earlier_version_kept_of_a_chat_still_counts() {
    let sandbox = Sandbox::new();
    plant_chat(&sandbox, "1798698333-1", KEPT_WHOLE);
    let path = added_agent(&sandbox, &hello_agent());
    for id in ["one", "three"] {
        another_agent(&sandbox, &path, id, &hello_agent());
    }
    let typed_there = b"/note\n/handoff\n/brief three\n@three look again\n";
    let opened = typed(&sandbox, &["resume", "1798698333-1"], &path, typed_there);
    assert!(opened.status.success(), "{}", stderr(&opened));
    assert!(stderr(&opened).contains("no provider review mode configured for Fake"));
    let drawn = stdout(&opened);
    for said in [
        "Constraints\n  4. keep the old command as it is (#2)\n",
        "  6. the columns are id, name and created_at (#6)\nPinned\n  7. #1, whole: plan an export\n",
        "  8. the export writes the columns (#12, 2 files changed), said by Two",
        "  | Another line that the developer added.\nSaved message:\n  | write the help text\n",
    ] {
        assert!(drawn.contains(said), "{said}\n{drawn}");
    }
    let (_, brief) = drawn.split_once("\nthree would be sent:\n").unwrap();
    assert!(brief.contains("- #20 Files changed during review"));
    for private in ["The columns, in order", "which time zone", "keep the old"] {
        assert!(!brief.contains(private), "{private}\n{brief}");
    }
}

// One that a later version keeps in a way this one does not know is neither
// opened nor deleted, and says why: this one would misread it.
#[test]
fn a_chat_a_later_version_kept_is_left_alone() {
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let later = KEPT_BEFORE.replacen("\"chat\":1", "\"chat\":2", 1);
    let record = plant_chat(&sandbox, "1798625825-1", &later);
    let before = std::fs::read(&record).unwrap();
    let listed = stdout(&sandbox.run(&["resume"], &[]));
    assert!(
        listed.contains("  kept by a newer telmoni, which can reopen it\n"),
        "{listed}"
    );
    for (args, why) in [
        (
            ["resume", "1798625825-1"],
            "telmoni: `1798625825-1` was kept by a newer telmoni, which can reopen it: this one \
             cannot read all of it, and would lose the rest\n",
        ),
        (
            ["forget", "1798625825-1"],
            "telmoni: `1798625825-1` was kept by a newer telmoni, which can reopen it: that one \
             can say whether it holds what is nowhere else\n",
        ),
    ] {
        let out = typed(&sandbox, &args, &path, b"hello\n");
        assert_eq!((out.status.code(), &*stderr(&out)), (Some(1), why));
    }
    assert_eq!(std::fs::read(&record).unwrap(), before);
}

// A chat its agent never opened is none to come back to: nothing of it is
// kept, and the next one is listed alone.
#[test]
fn a_chat_its_agent_never_opened_is_not_kept() {
    use support::{Step, expect, opening};
    let sandbox = Sandbox::new();
    let kept = || {
        let chats = std::fs::read_dir(sandbox.telmoni_dir().join("chats"));
        chats.map_or(0, |all| all.flatten().count())
    };
    let mut refuses = opening();
    refuses.truncate(refuses.len() - 2);
    refuses.extend([
        expect(r#""method":"session/new""#),
        Step::Send(serde_json::json!({ "jsonrpc": "2.0", "id": 2,
            "error": { "code": -32000, "message": "Authentication required" } })),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &refuses);
    let agent = sandbox.root.join("bin/opencode");
    let refused = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        stderr(&refused).contains("the agent is not signed in"),
        "{}",
        stderr(&refused)
    );
    assert_eq!(kept(), 0);
    std::fs::write(&agent, "#!/nowhere/at/all\n").unwrap();
    let unstarted = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert_eq!(unstarted.status.code(), Some(1));
    assert!(
        stderr(&unstarted).contains("starting "),
        "{}",
        stderr(&unstarted)
    );
    assert_eq!(kept(), 0);
    support::plant_agent(&agent, &hello_agent());
    let held = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert!(held.status.success(), "{}", stderr(&held));
    let listed = stdout(&sandbox.run(&["resume"], &[]));
    assert_eq!(listed.lines().count(), 3, "{listed}");
    assert!(listed.contains("  1 message  Fake  hello\n"), "{listed}");
}

/// Swaps two files so an interrupted undo or redo can leave both holding
/// the same text. The other text then lives only in the snapshots.
fn swapped(sandbox: &Sandbox, undo: bool) -> (String, String) {
    use support::{Step, done, edit, expect, opening};
    sandbox.checkout();
    std::fs::write(sandbox.work().join("a.txt"), "one\n").unwrap();
    std::fs::write(sandbox.work().join("b.txt"), "two\n").unwrap();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"swap""#),
        edit("a.txt", Some("one\n"), "two\n"),
        edit("b.txt", Some("two\n"), "one\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(sandbox, &steps);
    let input = if undo { "swap\n/undo\nyes\n" } else { "swap\n" };
    let made = typed(sandbox, &["chat"], &path, input.as_bytes());
    assert!(made.status.success(), "{}", stderr(&made));
    let expected = if undo {
        ["one\n", "two\n"]
    } else {
        ["two\n", "one\n"]
    };
    let actual =
        ["a.txt", "b.txt"].map(|name| std::fs::read_to_string(sandbox.work().join(name)).unwrap());
    assert_eq!(actual, expected);
    (sandbox.held(), path)
}

/// Leaves the record of `chat` as one killed as it put `paths` back leaves
/// it: its last line says what was begun. Returns the folder it is in.
fn killed_restoring(sandbox: &Sandbox, chat: &str, what: &str, paths: &[&str]) -> PathBuf {
    let chats = sandbox.telmoni_dir().join("chats");
    let record = chats.join(format!("{chat}.jsonl"));
    let held = std::fs::read_to_string(&record).unwrap();
    let mut rows = held.lines().rev();
    let was = rows
        .find_map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            Some(row.get("snapshot")?.as_str()?.to_owned())
        })
        .unwrap();
    let begun = serde_json::json!({ "restoring": what, "of": 1, "token": "7-9", "was": was,
        "paths": paths });
    std::fs::write(&record, format!("{held}{begun}\n")).unwrap();
    chats
}

/// How a chat that is kept is told to be deleted all the same.
fn by_hand(sandbox: &Sandbox, chat: &str) -> String {
    let kept = sandbox.telmoni_dir().join("chats").join(chat);
    format!(
        "To delete it by hand, remove the record {0}.jsonl and the snapshots in {0}.files",
        kept.display()
    )
}

// A chat that was killed in the middle of an undo is not forgotten while its
// snapshots alone hold what a file is to have back, nor where its folder is
// not there to look at: it is kept, and how to go on is said. It is forgotten
// once the undo is finished, or once an empty folder is there.
#[test]
fn a_chat_is_not_forgotten_while_it_alone_holds_what_a_file_held() {
    use support::{Step, opening};
    for gone in [false, true] {
        let sandbox = Sandbox::new();
        let (chat, path) = swapped(&sandbox, false);
        let at = |name: &str| sandbox.work().join(name);
        let chats = killed_restoring(&sandbox, &chat, "undo", &["a.txt", "b.txt"]);
        // The first is back, and what it held is not yet in the other.
        std::fs::write(at("a.txt"), "one\n").unwrap();
        if gone {
            std::fs::remove_dir_all(sandbox.work()).unwrap();
        }

        let mut forget = sandbox.command(&["forget", &chat], &[]);
        let refused = forget.current_dir(&sandbox.root).output().unwrap();
        assert_eq!(refused.status.code(), Some(1), "{}", stdout(&refused));
        let why = if gone {
            format!(
                ", and its folder {} is not there to tidy up in, so the chat is kept: to forget \
                 it all the same, make an empty folder there first",
                sandbox.work().display()
            )
        } else {
            format!(
                ". Put back: a.txt. Not put back: b.txt. Only this chat's snapshots still hold \
                 what is to be in b.txt, so the chat is kept: telmoni resume reopens it, and \
                 /undo then tries the rest again. {}",
                by_hand(&sandbox, &chat)
            )
        };
        assert_eq!(
            stderr(&refused),
            format!("telmoni: An undo of Fake's turn (\"swap\") was cut short{why}\n")
        );
        assert!(chats.join(format!("{chat}.files")).is_dir());

        if gone {
            std::fs::create_dir(sandbox.work()).unwrap();
        } else {
            let mut again = opening();
            again.push(Step::UntilInputCloses);
            support::plant_agent(&sandbox.root.join("bin").join("opencode"), &again);
            let finished = typed(&sandbox, &["resume", &chat], &path, b"/undo\nyes\n");
            assert!(finished.status.success(), "{}", stderr(&finished));
            assert_eq!(std::fs::read_to_string(at("b.txt")).unwrap(), "two\n");
        }
        let forgot = sandbox.run(&["forget", &chat], &[]);
        assert!(forgot.status.success(), "{}", stderr(&forgot));
        assert_eq!(std::fs::read_dir(&chats).unwrap().count(), 0);
    }
}

#[test]
fn forget_checks_an_interrupted_undo_or_redo_even_after_reopening() {
    use std::io::Write;
    use support::{Step, opening};
    for (what, first, second) in [("undo", "one\n", "two\n"), ("redo", "two\n", "one\n")] {
        let sandbox = Sandbox::new();
        let (chat, path) = swapped(&sandbox, what == "redo");
        let chats = killed_restoring(&sandbox, &chat, what, &["a.txt", "b.txt"]);
        let record = chats.join(format!("{chat}.jsonl"));
        std::fs::write(sandbox.work().join("a.txt"), first).unwrap();
        // A complete-looking end without its newline was never committed.
        let end = serde_json::json!({ what: 1, "paths": ["a.txt", "b.txt"] });
        std::fs::OpenOptions::new()
            .append(true)
            .open(&record)
            .unwrap()
            .write_all(end.to_string().as_bytes())
            .unwrap();
        let kept = sandbox.run(&["forget", &chat], &[]);
        assert_eq!(kept.status.code(), Some(1), "{}", stdout(&kept));
        assert!(stderr(&kept).contains("b.txt"), "{}", stderr(&kept));
        let mut again = opening();
        again.push(Step::UntilInputCloses);
        support::plant_agent(&sandbox.root.join("bin").join("opencode"), &again);
        let temporary = sandbox.work().join(".telmoni-put-back-7-9-1");
        for _ in 0..2 {
            let resumed = typed(&sandbox, &["resume", &chat], &path, b"");
            assert!(resumed.status.success(), "{}", stderr(&resumed));
            // A file made after recovery is ours, even if it reuses a temporary name.
            std::fs::write(&temporary, "mine").unwrap();
            let kept = sandbox.run(&["forget", &chat], &[]);
            assert_eq!(kept.status.code(), Some(1), "{}", stdout(&kept));
            let why = stderr(&kept);
            assert!(
                why.contains("b.txt")
                    && why.contains(&format!("/{what}"))
                    && why.ends_with(&format!(". {}\n", by_hand(&sandbox, &chat))),
                "{why}"
            );
            assert!(record.is_file() && record.with_extension("files").is_dir());
            assert_eq!(std::fs::read_to_string(&temporary).unwrap(), "mine");
        }
        // The missing text has a home again. The old operation needs no cleanup.
        std::fs::write(sandbox.work().join("b.txt"), second).unwrap();
        let forgot = sandbox.run(&["forget", &chat], &[]);
        assert!(forgot.status.success(), "{}", stderr(&forgot));
        assert_eq!(std::fs::read_to_string(&temporary).unwrap(), "mine");
        assert!(
            stdout(&forgot).starts_with("✓ Forgot"),
            "{}",
            stdout(&forgot)
        );
    }
}

// Where the snapshots can't be read, nothing tells whether the chat alone
// holds what a file held: it is kept, and why is said. ⚠ What the undo had
// taken away is back all the same: only the record knows which file it is,
// and the person is told how to delete that.
#[test]
fn a_chat_kept_as_its_snapshots_cannot_be_read_gives_back_what_was_taken_away() {
    for (damaged, why) in [
        (false, "this folder is not in a Git working tree"),
        (true, "the record or the snapshots may be damaged"),
    ] {
        let sandbox = Sandbox::new();
        let (chat, _) = swapped(&sandbox, false);
        let chats = killed_restoring(&sandbox, &chat, "undo", &["a.txt", "b.txt"]);
        let at = |name: &str| sandbox.work().join(name);
        // As it is once the first is back, and the second is taken away.
        std::fs::write(at("a.txt"), "one\n").unwrap();
        std::fs::rename(at("b.txt"), at(".telmoni-put-back-7-9-1-was")).unwrap();
        let record = chats.join(format!("{chat}.jsonl"));
        if damaged {
            let held = std::fs::read_to_string(&record).unwrap();
            let row = held.lines().find(|row| row.contains("\"by\"")).unwrap();
            let mut turn: serde_json::Value = serde_json::from_str(row).unwrap();
            turn["snapshot"] = "broken".into();
            std::fs::write(&record, held.replacen(row, &turn.to_string(), 1)).unwrap();
        } else {
            std::fs::remove_dir_all(at(".git")).unwrap();
        }
        let kept = sandbox.run(&["forget", &chat], &[]);
        assert_eq!(kept.status.code(), Some(1), "{}", stdout(&kept));
        assert_eq!(
            stderr(&kept),
            format!(
                "telmoni: An undo of Fake's turn (\"swap\") was cut short, and the snapshots of \
                 its files could not be read: {why}. The chat is kept. {}\n",
                by_hand(&sandbox, &chat)
            )
        );
        assert_eq!(std::fs::read_to_string(at("b.txt")).unwrap(), "one\n");
        assert!(!at(".telmoni-put-back-7-9-1-was").exists());
        assert!(record.is_file() && record.with_extension("files").is_dir());
    }
}

#[test]
fn forget_allows_a_later_edit_after_a_finished_undo() {
    let sandbox = Sandbox::new();
    let (chat, _) = swapped(&sandbox, true);
    let file = sandbox.work().join("a.txt");
    std::fs::write(&file, "mine\n").unwrap();
    let forgot = sandbox.run(&["forget", &chat], &[]);
    assert!(forgot.status.success(), "{}", stderr(&forgot));
    assert!(
        stdout(&forgot).starts_with("✓ Forgot"),
        "{}",
        stdout(&forgot)
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), "mine\n");
}

// A chat that was killed in the middle of an undo can be forgotten with no
// agent there to open it: what the undo had taken away is where it was, what
// it had come to is said where a snapshot tells, and what nothing else may
// hold is kept, and named.
#[test]
fn a_chat_killed_in_the_middle_of_an_undo_can_be_forgotten() {
    use support::{Step, done, edit, expect, opening};
    for (lost, saved) in [(false, false), (true, false), (false, true)] {
        let sandbox = Sandbox::new();
        sandbox.checkout();
        let at = |name: &str| sandbox.work().join(name);
        let mut steps = opening();
        steps.push(expect(r#""text":"go""#));
        for name in ["a.txt", "b.txt"] {
            std::fs::write(at(name), "old\n").unwrap();
            steps.push(edit(name, Some("old\n"), "new\n"));
        }
        steps.extend([done(3, "end_turn"), Step::UntilInputCloses]);
        let path = added_agent(&sandbox, &steps);
        let made = typed(&sandbox, &["chat"], &path, b"go\n");
        assert!(made.status.success(), "{}", stderr(&made));
        let chat = sandbox.held();
        let chats = killed_restoring(&sandbox, &chat, "undo", &["a.txt", "b.txt"]);
        // As it is once one file is put back, and the other is taken away.
        std::fs::write(at("a.txt"), "old\n").unwrap();
        let aside = ".telmoni-put-back-7-9-1-was";
        std::fs::rename(at("b.txt"), at(aside)).unwrap();
        std::fs::write(at(".telmoni-put-back-7-9-1"), "old\n").unwrap();
        if lost {
            std::fs::remove_dir_all(chats.join(format!("{chat}.files"))).unwrap();
        }
        if saved {
            // The person saved both: in its place, and where it was open still.
            std::fs::write(at("b.txt"), "mine\n").unwrap();
            std::fs::write(at(aside), "mine too\n").unwrap();
        }

        // Nothing is put back beside an agent at work there.
        let other = std::fs::File::open(sandbox.work()).unwrap();
        other.try_lock().unwrap();
        let refused = sandbox.run(&["forget", &chat], &[]);
        other.unlock().unwrap();
        assert_eq!(refused.status.code(), Some(1), "{}", stdout(&refused));
        let why = "is tidied up first: an agent of another chat is at work in ";
        assert!(stderr(&refused).contains(why), "{}", stderr(&refused));
        assert!(at(aside).exists());

        let forgot = sandbox.run(&["forget", &chat], &[]);
        assert!(forgot.status.success(), "{}", stderr(&forgot));
        let kept = "(what stood where a file was put back, and no snapshot is known to hold, is \
                    kept as .telmoni-put-back-7-9-1-was)\n";
        let undo = "An undo of Fake's turn (\"go\") was cut short";
        let came = if lost {
            format!(
                "({undo}, and no snapshot tells which of these files it had put back: a.txt, \
                 b.txt)\n"
            )
        } else {
            format!("({undo}. Put back: a.txt. Not put back: b.txt)\n")
        };
        let kept = if saved { kept } else { "" };
        assert_eq!(
            stdout(&forgot),
            format!(
                "{kept}{came}✓ Forgot {chat}; each agent's own record of its session is its own, \
                 and is kept\n"
            )
        );
        let read = |name: &str| std::fs::read_to_string(at(name)).ok();
        assert_eq!(read("a.txt").as_deref(), Some("old\n"));
        let (b, beside) = match saved {
            true => ("mine\n", Some("mine too\n")),
            false => ("new\n", None),
        };
        assert_eq!(read("b.txt").as_deref(), Some(b));
        assert_eq!(read(aside).as_deref(), beside);
        assert_eq!(read(".telmoni-put-back-7-9-1"), None);
        let left: Vec<_> = std::fs::read_dir(&chats).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
    }
}

// A chat killed in the middle of an undo loses no file: each is there, as
// the turn left it or as the undo does. Opened again it puts away what it had
// set aside and says what it had done, and the undo can then be finished.
#[test]
fn a_chat_killed_in_the_middle_of_an_undo_loses_no_file() {
    use std::io::Write as _;
    use std::process::Stdio;
    use support::{Step, done, edit, expect, opening};
    const MANY: usize = 300;
    let sandbox = Sandbox::new();
    sandbox.checkout();
    let names: Vec<String> = (0..MANY).map(|n| format!("f{n:03}")).collect();
    let read = |name: &String| std::fs::read_to_string(sandbox.work().join(name));
    for name in &names {
        std::fs::write(sandbox.work().join(name), "old\n").unwrap();
    }
    let mut steps = opening();
    steps.push(expect(r#""text":"go""#));
    steps.extend(names.iter().map(|name| edit(name, Some("old\n"), "new\n")));
    steps.extend([done(3, "end_turn"), Step::UntilInputCloses]);
    let path = added_agent(&sandbox, &steps);
    let made = typed(&sandbox, &["chat"], &path, b"go\n");
    assert!(made.status.success(), "{}", stderr(&made));
    let chat = sandbox.held();
    let mut again = opening();
    again.push(Step::UntilInputCloses);
    support::plant_agent(&sandbox.root.join("bin").join("opencode"), &again);

    let mut undoing = sandbox
        .command(&["resume", &chat], &[("PATH", &path)])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = undoing.stdin.take().unwrap();
    input.write_all(b"/undo\nyes\n").unwrap();
    let begun = std::time::Instant::now();
    while read(&names[0]).ok().as_deref() != Some("old\n") {
        assert!(begun.elapsed().as_secs() < 20, "nothing was put back");
    }
    undoing.kill().unwrap();
    undoing.wait().unwrap();

    let opened = typed(&sandbox, &["resume", &chat], &path, b"/quit\n");
    assert!(opened.status.success(), "{}", stderr(&opened));
    let said = stdout(&opened);
    let held: Vec<String> = names.iter().map(|name| read(name).unwrap()).collect();
    let back = held.iter().filter(|held| *held == "old\n").count();
    assert!((1..MANY).contains(&back), "killed too late to tell: {said}");
    assert!(held.iter().all(|held| held == "old\n" || held == "new\n"));
    let files = if back == 1 {
        "1 file"
    } else {
        &format!("{back} files")
    };
    assert!(
        said.contains(&format!("putting {files} back as before it: f000"))
            && said.contains("; the chat was cut short in the middle of it)\n"),
        "{said}"
    );
    let there = std::fs::read_dir(sandbox.work()).unwrap().count();
    assert_eq!(there, MANY + 1, "the files and the repository alone");

    let finished = typed(&sandbox, &["resume", &chat], &path, b"/undo\nyes\n");
    let rest = MANY - back;
    assert!(
        stderr(&finished).contains(&format!("? Put these {rest} files back?"))
            || rest == 1 && stderr(&finished).contains("? Put this file back?"),
        "{}",
        stderr(&finished)
    );
    assert!(names.iter().all(|name| read(name).unwrap() == "old\n"));
    let forgot = sandbox.run(&["forget", &chat], &[]);
    assert!(forgot.status.success(), "{}", stderr(&forgot));
}

/// Another stand-in playing `steps`, added by its command as `id`.
fn another_agent(sandbox: &Sandbox, path: &str, id: &str, steps: &[support::Step]) {
    let program = sandbox.root.join(id);
    support::plant_agent(&program, steps);
    let program = program.to_str().unwrap();
    let added = sandbox.run(
        &["agent", "add", id, "--command", program],
        &[("PATH", path)],
    );
    assert!(added.status.success(), "{}", stderr(&added));
}

/// `opening`, then an answer to each prompt with one of `said`; every message
/// it is sent is kept in `kept`.
fn answering(kept: &Path, opening: Vec<support::Step>, said: &[&str]) -> Vec<support::Step> {
    use support::{Step, chunk, done, expect};
    let mut steps = vec![Step::Keep(kept.to_owned())];
    steps.extend(opening);
    for (said, id) in said.iter().zip(3..) {
        steps.extend([
            expect(r#""method":"session/prompt""#),
            chunk(said),
            done(id, "end_turn"),
        ]);
    }
    steps.push(Step::UntilInputCloses);
    steps
}

/// How `child` ended, given `limit` to: one still running then is killed.
fn ended_within(
    child: &mut std::process::Child,
    limit: std::time::Duration,
) -> Option<std::process::ExitStatus> {
    let until = std::time::Instant::now() + limit;
    while std::time::Instant::now() < until {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    None
}

/// `telmoni` with `line` at a terminal, the shell having done `first`.
#[cfg(target_os = "linux")]
fn at_a_terminal_after(
    sandbox: &Sandbox,
    path: &str,
    first: &str,
    line: &str,
) -> std::process::Child {
    use std::process::Stdio;
    // Dash can report 130 after Ctrl-C even when the chat exits cleanly.
    // Replace the shell, but keep it for follow-up commands.
    let exec = if line.contains(';') { "" } else { "exec " };
    let line = format!("{first}; {exec}'{}' {line}", env!("CARGO_BIN_EXE_telmoni"));
    Command::new("/usr/bin/script")
        .args(["-qec", &line, "/dev/null"])
        .current_dir(sandbox.work())
        .env_clear()
        .env("HOME", sandbox.home())
        .env("PATH", path)
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

// ⚠ What an agent rejected, or refused, it does not have: what went with it
// goes again with the next message, the last answer there was still whole,
// and is shown for a yes again where the agent took nothing in.
#[test]
fn what_went_with_a_message_an_agent_turned_down_goes_again() {
    use support::{Step, chunk, done, expect, opening, opening_as, prompts};
    let answer = "first line\nsecond line";
    let rejects = Step::Send(serde_json::json!({ "jsonrpc": "2.0", "id": 3,
        "error": { "code": -32602, "message": "invalid params" } }));
    let cases = [
        (
            rejects,
            "/other review\nyes\n/other try again\nyes\n",
            // It never had the message, so that is told as what it missed.
            Some(
                "- #3 The developer, to Other: review\n\
                 - #4 Other said nothing (its turn ended: error: invalid params)\n",
            ),
        ),
        // One that refused has read what went with it: no question again, and
        // what it refused is not told to it.
        (
            done(3, "refusal"),
            "/other review\nyes\n/other try again\n",
            None,
        ),
    ];
    for (answered, input, told_again) in cases {
        let sandbox = Sandbox::new();
        let (first, second) = (
            sandbox.root.join("to-first"),
            sandbox.root.join("to-second"),
        );
        let path = added_agent(&sandbox, &answering(&first, opening(), &[answer, "well"]));
        let mut steps = vec![Step::Keep(second.clone())];
        steps.extend(opening_as("Other", serde_json::Value::Null));
        steps.extend([
            expect("session/prompt"),
            answered,
            expect("session/prompt"),
            chunk("got it"),
            done(4, "end_turn"),
            Step::UntilInputCloses,
        ]);
        another_agent(&sandbox, &path, "other", &steps);
        let out = typed(
            &sandbox,
            &["chat"],
            &path,
            format!("task\n{input}").as_bytes(),
        );
        assert!(out.status.success(), "{}", stderr(&out));
        let sent = prompts(&second);
        assert_eq!(sent.len(), 2, "{}\n{sent:?}", stderr(&out));
        for (told, message) in sent.iter().zip(["review", "try again"]) {
            assert_eq!(told.len(), 2, "{sent:?}");
            assert_eq!(told[1], message);
            assert!(
                told[0].contains("- #2 Fake answered, in full:\n> first line\n> second line\n"),
                "{}",
                told[0]
            );
        }
        match told_again {
            Some(told_again) => assert!(sent[1][0].contains(told_again), "{}", sent[1][0]),
            None => assert!(!sent[1][0].contains("Other"), "{}", sent[1][0]),
        }
        assert_eq!(prompts(&first), [["task"]]);
    }
}

// ⚠ A chat killed while its agent works holds its folder no longer, and leaves
// no agent at work there: the next waits for that one to end, and says what
// may be half done.
#[test]
fn a_chat_killed_at_work_in_a_folder_keeps_nobody_out_of_it() {
    use std::io::Write;
    use std::process::Stdio;
    use support::{Step, chunk, done, expect, opening, opening_as, shell};
    let sandbox = Sandbox::new();
    let at_work = sandbox.root.join("at-work");
    support::fifo(&at_work);
    let mut first = opening();
    first.extend([
        expect(r#""method":"session/prompt""#),
        shell(&format!(
            "printf half >half.txt; echo >'{}'",
            at_work.display()
        )),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &first);
    let to_second = sandbox.root.join("to-second");
    let mut second = vec![Step::Keep(to_second.clone())];
    second.extend(opening_as("Other", serde_json::Value::Null));
    second.extend([
        expect(r#""method":"session/prompt""#),
        chunk("second is done\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    another_agent(&sandbox, &path, "other", &second);
    let chat = |agent: &str| {
        let mut chat = sandbox
            .command(&["chat", "--agent", agent], &[("PATH", &path)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut keys = chat.stdin.take().unwrap();
        keys.write_all(b"work\n").unwrap();
        (chat, keys)
    };
    let (mut one, _keys_of_one) = chat("opencode");
    std::fs::read(&at_work).unwrap();
    let (two, keys_of_two) = chat("other");
    read_until(two.stderr.as_ref().unwrap(), "Ctrl-C stops waiting)\n");
    one.kill().unwrap();
    one.wait().unwrap();
    drop(keys_of_two);
    let two = output_of(two);
    assert!(two.status.success(), "{}", stderr(&two));
    let told = "Another chat was cut short while Fake was at work in this folder: what it did \
                there may be half done";
    assert!(stdout(&two).contains(told), "{}", stdout(&two));
    assert!(stdout(&two).ends_with("second is done\n"));
    let prompts = support::prompts(&to_second);
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0][0].contains(told), "{prompts:?}");
}

fn provider_modes(current: &str) -> serde_json::Value {
    serde_json::json!([{"id":"policy","category":"mode","type":"select","currentValue":current,
        "options":[{"value":"usual","name":"Work"},{"value":"locked","name":"Inspect"}]}])
}

fn configure_review(sandbox: &Sandbox, id: &str, mode: &str) {
    let out = sandbox.run(&["agent", "review-mode", id, mode], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn review_modes_are_specific_to_the_agent_that_was_configured() {
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let saved = || std::fs::read_to_string(sandbox.telmoni_dir().join("config.json")).unwrap();
    for args in [
        &["unknown", "locked"],
        &["opencode", ""],
        &["opencode", "bad\nid"],
    ] {
        let out = sandbox.run(&["agent", "review-mode", args[0], args[1]], &[]);
        assert!(!out.status.success());
    }
    configure_review(&sandbox, "opencode", "locked");
    assert!(saved().contains("locked"));
    assert!(
        sandbox
            .run(&["agent", "remove", "opencode"], &[])
            .status
            .success()
    );
    assert!(!saved().contains("locked"));
    another_agent(&sandbox, &path, "other", &hello_agent());
    configure_review(&sandbox, "other", "locked");
    assert!(saved().contains("locked"));
    another_agent(&sandbox, &path, "other", &hello_agent());
    assert!(!saved().contains("locked"));
}

// `/model` asks the person's other agents, and one that does not answer holds
// up nobody: Ctrl-C gives up on it and the chat goes on, a message behind it
// is not sent, and `/quit` ends the chat there and then. None of them is left
// running.
#[cfg(target_os = "linux")]
#[test]
fn an_agent_that_does_not_say_what_it_offers_is_not_waited_for_past_an_interrupt() {
    use std::io::Write;
    use std::time::Duration;
    use support::{Step, chunk, done, expect, opening, shell};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"go on""#),
        chunk("still here\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let running = sandbox.root.join("running");
    support::fifo(&running);
    // It holds the pipe open for as long as it runs, and says nothing.
    let mute = [
        shell(&format!("exec 3>\"{}\"", running.display())),
        Step::UntilInputCloses,
    ];
    another_agent(&sandbox, &path, "mute", &mute);
    let begin = "export TERM=xterm; /bin/stty rows 24 cols 1000";
    let mut chat = at_a_terminal_after(&sandbox, &path, begin, "chat --lines");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    let mut shown = read_until(&screen, "> ");
    for (typed, leaves) in [
        ("/model\n", "\u{3}"),
        ("/theirs hello\n", "\u{3}"),
        ("/model\n", "/quit\n"),
    ] {
        keys.write_all(typed.as_bytes()).unwrap();
        // Opening it returns once the agent runs, and reading ends as it does.
        let mut asked = std::fs::File::open(&running).unwrap();
        keys.write_all(leaves.as_bytes()).unwrap();
        std::io::Read::read_to_end(&mut asked, &mut Vec::new()).unwrap();
        if leaves == "\u{3}" {
            shown += &read_until(&screen, "(stopped asking; nothing was sent)\r\n");
            shown += &read_until(&screen, "> ");
        }
        if typed.starts_with("/theirs") {
            // As long as a person takes to read it: sooner was for the other.
            std::thread::sleep(Duration::from_millis(600));
            keys.write_all(b"go on\n").unwrap();
            shown += &read_until(&screen, "still here\r\n");
            shown += &read_until(&screen, "> ");
        }
    }
    let ended = ended_within(&mut chat, Duration::from_secs(8));
    assert_eq!(ended.and_then(|status| status.code()), Some(0), "{shown}");

    // A wait behind a cancelled turn cannot take the promised exit key.
    let mut first = opening();
    first.extend([
        expect("session/prompt"),
        chunk("Running"),
        expect("session/cancel"),
        done(3, "cancelled"),
        Step::UntilInputCloses,
    ]);
    support::plant_agent(&sandbox.root.join("bin/opencode"), &first);
    support::plant_agent(&sandbox.root.join("mute"), &[Step::UntilInputCloses]);
    for (cmd, waiting) in [
        ("/model\n", "asking your other agents"),
        ("@mute hi\n", "starting mute"),
    ] {
        let mut chat = Shown::new(&sandbox, &path, "");
        chat.until(&["Fake 1.0"]);
        chat.press("go\n", &["Running"]);
        chat.press(cmd, &["held until this turn ends"]);
        chat.press("\x03", &["Ctrl-C again to exit", waiting]);
        chat.press("\x03", &[]);
        assert!(ended_within(&mut chat.chat, PATIENCE).is_some_and(|s| s.success()));
    }
}

// A copy of the chat that an earlier version left can hold more than its agent
// may read: that is gone before any agent runs. This one fails as it is started,
// so nothing else can have been at the copy, however fast the computer is.
#[test]
fn an_older_copy_is_emptied_though_its_agent_cannot_start() {
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let out = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert!(out.status.success(), "{}", stderr(&out));
    let chat = sandbox.held();
    let copy = sandbox
        .telmoni_dir()
        .join(format!("shared/opencode/{chat}.md"));
    std::fs::write(&copy, "all of it, with SECRET-ONE\n").unwrap();
    std::fs::write(sandbox.root.join("bin/opencode"), "#!/nowhere\n").unwrap();
    let out = typed(&sandbox, &["resume", &chat], &path, b"");
    assert!(!out.status.success(), "{}", stdout(&out));
    let left = std::fs::read_to_string(&copy).unwrap_or_default();
    assert!(!left.contains("SECRET"), "{left}\n{}", stderr(&out));
}

// Where the copy of a chat can be neither written nor emptied, its agent could
// still read what is kept from it since: it is sent nothing, and is not started.
#[cfg(unix)]
#[test]
fn an_agent_whose_copy_cannot_be_emptied_gets_nothing() {
    use support::{Step, chunk, done, expect, expect_all, opening, opening_as, shell};
    let sandbox = Sandbox::new();
    let copies = sandbox.telmoni_dir().join("shared/other");
    let locks = |modes: [&str; 2]| {
        let [files, folder] = modes;
        let at = copies.display();
        shell(&format!(
            "/bin/chmod {files} '{at}'/*.md; /bin/chmod {folder} '{at}'"
        ))
    };
    let turn = |id: u64, says: &str| {
        [
            expect(r#""method":"session/prompt""#),
            chunk(says),
            done(id, "end_turn"),
        ]
    };
    let mut steps = opening();
    steps.extend(turn(3, "SECRET-ONE"));
    steps.push(expect(r#""method":"session/prompt""#));
    steps.extend([locks(["400", "500"]), chunk("locked"), done(4, "end_turn")]);
    steps.push(Step::UntilInputCloses);
    let path = added_agent(&sandbox, &steps);
    let other = sandbox.root.join("bin/other");
    let mut steps = opening_as("Other", serde_json::json!(null));
    steps.extend(turn(3, "read"));
    steps.push(Step::UntilInputCloses);
    support::plant_agent(&other, &steps);
    let added = [
        "agent",
        "add",
        "other",
        "--command",
        other.to_str().unwrap(),
    ];
    assert!(sandbox.run(&added, &[("PATH", &path)]).status.success());

    // One that is in the chat.
    let lines = b"hello\n@other look\nyes\n@opencode lock\nyes\n/exclude 2 @other\n@other go\n";
    let out = typed(&sandbox, &["chat"], &path, lines);
    let told = "it could still read what you kept from it";
    assert!(
        stderr(&out).contains(&format!("nothing was sent to Other: {told}")),
        "{out:?}"
    );
    let end = "locked\n(nothing was sent; still Fake)\n";
    assert!(stdout(&out).ends_with(end), "{out:?}");

    // One that would be started. It stands in for an agent that reads at once.
    let chmod = |mode: &str, path: &Path| {
        let done = Command::new("/bin/chmod").arg(mode).arg(path).status();
        assert!(done.unwrap().success());
    };
    let chat = sandbox.held();
    let copy = copies.join(format!("{chat}.md"));
    assert!(
        std::fs::read_to_string(&copy)
            .unwrap()
            .contains("SECRET-ONE")
    );
    chmod("700", &copies);
    chmod("600", &copy);
    let started = sandbox.root.join("started");
    let mut steps = vec![shell(&format!("echo > '{}'", started.display()))];
    steps.extend(opening_as("Other", serde_json::json!(null)));
    support::plant_agent(&other, &steps);
    let mut steps = opening();
    steps.push(expect_all(&[r#""method":"session/prompt""#]));
    steps.extend([locks(["400", "500"]), chunk("locked"), done(3, "end_turn")]);
    steps.push(Step::UntilInputCloses);
    support::plant_agent(&sandbox.root.join("bin/opencode"), &steps);
    let resume = ["resume", &chat, "--agent", "opencode"];
    let out = typed(
        &sandbox,
        &resume,
        &path,
        b"lock\nyes\n/exclude 1 @other\n@other go\nyes\n",
    );
    chmod("700", &copies);
    let refused = format!("(other could not be started: {told}");
    assert!(stdout(&out).contains(&refused), "{out:?}");
    assert!(!started.exists());
}

// A terminal set up to draw signs twice as wide says so when it is asked, and no
// row is too long for it from then on.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_fits_a_terminal_that_draws_its_signs_wide() {
    use std::io::Write;
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let begin = "export TERM=xterm; /bin/stty rows 24 cols 90";
    let mut chat = at_a_terminal_after(&sandbox, &path, begin, "chat");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    read_until(&screen, "\x1b[2;1H·\x1b[6n");
    let rule = format!("H{}\x1b[K", "─".repeat(89));
    drawn_until(&screen, &[&rule, "● Fake 1.0"]);
    // Most answer so, and nothing changes.
    keys.write_all(b"\x1b[2;2R").unwrap();
    keys.write_all(b"a").unwrap();
    let typed = read_until(&screen, "› a");
    assert!(!typed.contains('─'), "{typed:?}");
    keys.write_all(b"\x1b[2;3R").unwrap();
    read_until(&screen, &format!("H{}\x1b[K", "─".repeat(44)));
    keys.write_all(b"\x15/quit\n").unwrap();
    drop(keys);
    let ended = ended_within(&mut chat, PATIENCE);
    assert!(ended.is_some_and(|status| status.success()));
}

/// Simulate another writer. The idle screen briefly checks the same lock.
#[cfg(target_os = "linux")]
fn take_folder(sandbox: &Sandbox) -> std::fs::File {
    let folder = std::fs::File::open(sandbox.work()).unwrap();
    let until = std::time::Instant::now() + PATIENCE;
    loop {
        match folder.try_lock() {
            Ok(()) => return folder,
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < until => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(why) => panic!("could not take the folder: {why}"),
        }
    }
}

/// A chat on the screen at a terminal with 30 rows, and what it drew there since
/// something was typed last.
#[cfg(target_os = "linux")]
struct Shown {
    chat: std::process::Child,
    keys: std::process::ChildStdin,
    screen: std::process::ChildStdout,
    drawn: String,
}

#[cfg(target_os = "linux")]
impl Shown {
    fn new(sandbox: &Sandbox, path: &str, line: &str) -> Self {
        // The shell between has Ctrl-C too, and goes on.
        let begin = "trap ':' INT; unset NO_COLOR; export TERM=xterm; \
                     /bin/stty rows 30 cols 110";
        Self::start(sandbox, path, begin, line)
    }

    fn start(sandbox: &Sandbox, path: &str, begin: &str, line: &str) -> Self {
        let mut chat = at_a_terminal_after(sandbox, path, begin, line);
        let (keys, screen) = (chat.stdin.take().unwrap(), chat.stdout.take().unwrap());
        let drawn = String::new();
        Self {
            chat,
            keys,
            screen,
            drawn,
        }
    }

    /// Types `keys`, what was there before having been read, and waits until all
    /// of `parts` are drawn.
    fn types(&mut self, keys: &str, parts: &[&str]) {
        std::thread::sleep(std::time::Duration::from_millis(600));
        self.press(keys, parts);
    }

    fn press(&mut self, keys: &str, parts: &[&str]) {
        use std::io::Write;
        self.drawn.clear();
        self.keys.write_all(keys.as_bytes()).unwrap();
        self.until(parts);
    }

    /// All the rows from one repaint, even when only the focus changed.
    fn frame(&mut self) -> String {
        self.press("\x0c", &[]);
        read_until(&self.screen, "\x1b[H\x1b[J");
        read_until(&self.screen, "\x1b[?2026l")
    }

    fn copies(&mut self, payload: &str) {
        assert!(!self.frame().contains("\x1b]52;"));
        self.press("\x19", &["Copy requested"]);
        assert_eq!(self.drawn.matches("\x1b]52;").count(), 1);
        assert!(
            self.drawn.contains(&format!("\x1b]52;c;{payload}\x1b\\")),
            "{:?}",
            self.drawn
        );
        assert!(!self.frame().contains("\x1b]52;"));
    }

    fn resize(&mut self, tty: &Path, height: &str, width: &str) {
        let name = std::fs::read_to_string(tty).unwrap();
        let resized = Command::new("/bin/stty")
            .args(["-F", name.trim(), "rows", height, "cols", width])
            .status()
            .unwrap();
        assert!(resized.success());
        self.press("", &[&format!("\x1b[{height};1H")]);
    }

    fn until(&mut self, parts: &[&str]) {
        self.wait_for(|drawn| parts.iter().all(|part| drawn.contains(part)));
    }

    fn wait_for(&mut self, ready: impl Fn(&str) -> bool) {
        let until = std::time::Instant::now() + PATIENCE;
        while !ready(&self.drawn) {
            assert!(std::time::Instant::now() < until, "{:?}", self.drawn);
            self.drawn += &next_frame(&self.screen, &self.drawn);
        }
    }

    /// Has all of the screen drawn again. The list of agents then reads `list`, and
    /// the message box and the row below it tell of `name` in its `colour`.
    fn tells(&mut self, list: &str, name: &str, colour: &str) {
        use std::io::Write;
        let since = self.drawn.len();
        self.keys.write_all(b"\x0c").unwrap();
        let clear = "\x1b[H\x1b[J";
        self.wait_for(|drawn| drawn[since..].contains(clear));
        let (_, all) = self.drawn[since..].split_once(clear).unwrap();
        Self::check_rows(all, list, name, colour);
    }

    /// Check the last version of each row, including changes just before exit.
    fn check_rows(all: &str, list: &str, name: &str, colour: &str) {
        let row = |at: usize| {
            let (_, row) = all
                .rsplit_once(&format!("\x1b[{at};1H"))
                .unwrap_or_else(|| panic!("row {at} was not redrawn: {all:?}"));
            row.split_once("\x1b[K").unwrap().0
        };
        assert_eq!(row(2), list);
        let (sign, said) = (row(28), row(30));
        assert!(
            sign.starts_with(&format!("\x1b[1;{colour}m› \x1b[0m")),
            "{sign:?}"
        );
        assert!(
            said.ends_with(&format!("\x1b[1;{colour}m{name}\x1b[0m")),
            "{said:?}"
        );
    }

    fn quits(mut self) -> String {
        self.types("/quit\n", &[]);
        let last = read_until(&self.screen, "\x1b[?1049l");
        let ended = ended_within(&mut self.chat, PATIENCE);
        assert!(ended.is_some_and(|status| status.success()));
        last
    }
}

#[cfg(target_os = "linux")]
impl Drop for Shown {
    /// A test that fails leaves no chat behind.
    fn drop(&mut self) {
        let _ = self.chat.kill();
        let _ = self.chat.wait();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_screen_compares_replies_without_sending_them() {
    use serde_json::json;
    use support::{Step, done, expect, opening, opening_as, prompts, says, update};
    let sandbox = Sandbox::new();
    let [fake, other, tty] = ["fake-log", "other-log", "tty"].map(|name| sandbox.root.join(name));
    let whole = |id: &str, text: &str| {
        update(
            "agent_message",
            json!({"messageId":id, "content":[{"type":"text","text":text}]}),
        )
    };
    let mut first = opening();
    first.extend([
        Step::Keep(fake.clone()),
        expect("hello"),
        says("m", "obsolete"),
        update(
            "tool_call",
            json!({"toolCallId":"t","title":"tool output","kind":"read","status":"completed"}),
        ),
        says("gone", "withdrawn"),
        whole("gone", ""),
        whole("m", "private answer"),
        says("tail", "\u{202e}final word"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &first);
    let mut named = opening_as("Other", serde_json::Value::Null);
    named.extend([
        Step::Keep(other.clone()),
        expect("review"),
        says("m", "second answer"),
        done(3, "end_turn"),
        expect("my draft"),
        says("next", "got it"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    another_agent(&sandbox, &path, "other", &named);
    let begin = format!(
        "/usr/bin/tty >'{}'; export TERM=xterm; /bin/stty rows 24 cols 120",
        tty.display()
    );
    let mut chat = Shown::start(&sandbox, &path, &begin, "chat --agent opencode");
    chat.until(&["› Fake"]);
    chat.press("hello\n", &["1 reply"]);
    chat.press(
        "/exclude 2 @other\n@other review\n",
        &["Send it to Other?", "Answer ›"],
    );
    chat.types("yes\n", &["2 replies"]);
    let folded = chat.frame();
    assert!(folded.contains("▸ Other · history"), "{folded:?}");
    assert!(!folded.contains("would be sent") && !folded.contains("  | review"));
    chat.press("\x0f\x1b[D", &["Hand-off"]);
    chat.frame();
    chat.press(" ", &["▾ Other"]);
    let start = chat.frame();
    chat.press("\x1b[6~", &["  | review"]);
    let detail = start + &chat.frame();
    assert!(detail.contains("hello") && !detail.contains("private answer"));
    chat.press("\x0f", &["2 replies"]);
    chat.frame();
    chat.press(
        "my daft\x1b[D\x1b[D\x1b[D\x07\x1b[D \x1b[C ",
        &["Compare A and B"],
    );
    for small in [false, true] {
        if small {
            chat.resize(&tty, "8", "32");
            assert!(chat.drawn.contains("\x1b[8;1HCompare A and B"));
        }
        let both = chat.frame();
        assert_eq!(both.contains("│ final word"), !small);
        for hidden in ["withdrawn", "obsolete", "tool output", "\u{202e}"] {
            assert!(!both.contains(hidden), "{both:?}");
        }
        for part in [
            "A  #2 Fake",
            "│ private answer",
            "* B  #4 Other",
            "│ second answer",
            "Ctrl-G back",
        ] {
            assert!(both.contains(part), "{both:?}");
        }
        if !small {
            chat.copies("c2Vjb25kIGFuc3dlcg==");
            chat.press("\x1b[D", &["* A  #2"]);
            chat.copies("cHJpdmF0ZSBhbnN3ZXIKZmluYWwgd29yZA==");
            chat.press("\x1b[C", &["* B  #4", "Compare A and B"]);
        }
    }
    chat.press("\x07", &["› my d\x1b7aft"]);
    // Let the return paint finish before typing again. The PTY can forward
    // its last byte while the writer is still completing that paint.
    let back = chat.frame();
    assert!(
        back.contains("› Other") && back.contains("› my d\x1b7aft"),
        "{back:?}"
    );
    chat.press("r\n", &["got it"]);
    chat.quits();
    assert_eq!(prompts(&fake), [["hello"]]);
    let sent = prompts(&other);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].last().unwrap(), "review");
    assert_eq!(sent[1], ["my draft"]);
    assert!(
        !sent
            .iter()
            .flatten()
            .any(|block| block.contains("private answer"))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn the_screen_copies_the_selected_command_and_each_snapshot_diff() {
    use support::{Step, done, edit, expect, opening, prompts, update};
    let sandbox = Sandbox::new();
    sandbox.checkout();
    let file = sandbox.work().join("a.txt");
    let log = sandbox.root.join("sent");
    std::fs::write(&file, "old\n").unwrap();
    let mut steps = opening();
    steps.extend([
        Step::Keep(log.clone()),
        expect("hello"),
        update(
            "tool_call",
            serde_json::json!({"toolCallId":"cmd","kind":"execute","title":"check",
            "rawInput":{"command":"printf 'hi'  \nexit\t0"},"status":"completed"}),
        ),
        edit("long", None, &("n\n".repeat(400) + "END\n")),
        edit("a.txt", Some("old\n"), "new\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut chat = Shown::new(&sandbox, &path, "");
    chat.until(&["› Fake"]);
    chat.press("hello\n", &["Finished"]);
    let folded = chat.frame();
    assert!(
        folded.contains("▸ $ printf") && !folded.contains("+ new"),
        "{folded:?}"
    );
    chat.press("draft\x0f", &["Tool · Space opens"]);
    chat.frame();
    chat.press(" ", &["Diff 1/1"]);
    let edit = chat.frame();
    assert!(
        edit.contains("\x1b[31m  - old") && edit.contains("\x1b[32m  + new"),
        "{edit:?}"
    );
    chat.press("\x1b[D", &["Tool · Space opens"]);
    chat.frame();
    chat.press(" ", &["Diff 1/1"]);
    chat.press(&"\x1b[6~".repeat(20), &["+ END"]);
    chat.press("\x1b[D", &["Tool · Space opens"]);
    chat.frame();
    chat.press(" ", &["* Command"]);
    chat.copies("cHJpbnRmICdoaScgIApleGl0CTA=");
    chat.press("\x1b[D", &["Message · You"]);
    chat.copies("aGVsbG8=");
    chat.press("\x0f", &["draft"]);
    chat.frame();
    std::fs::write(file, "hand\n").unwrap();
    chat.press("\x15/changes a.txt\n", &["Since then:", "+ hand"]);
    // Let the screen publish the new page before Ctrl-O selects from it.
    chat.frame();
    chat.press("\x0f", &["* Diff"]);
    chat.copies("wrEgYS50eHQKICAtIG5ldwogICsgaGFuZA==");
    chat.press("\x1b[D", &["* Diff"]);
    chat.copies("wrEgYS50eHQKICAtIG9sZAogICsgbmV3");
    chat.press("\x0f", &["Since then:"]);
    chat.frame();
    let long = sandbox.work().join("long");
    std::fs::write(long, "m\n".repeat(400) + "LAST\n").unwrap();
    chat.press("/changes long\n", &["+ LAST"]);
    chat.quits();
    assert_eq!(prompts(&log), [["hello"]]);
}

#[cfg(target_os = "linux")]
fn wait_for_file(file: &Path) -> support::Step {
    let path = support::quoted(&file.to_string_lossy());
    support::shell(&format!("until [ -e {path} ]; do /bin/sleep 0.05; done"))
}

#[cfg(target_os = "linux")]
#[test]
fn the_screen_styles_a_reply_while_it_streams_and_keeps_the_page_being_read() {
    use support::{Step, begun, over, prompts, says};
    for v2 in [false, true] {
        let sandbox = Sandbox::new();
        let log = sandbox.root.join("prompts");
        let wait = |name| wait_for_file(&sandbox.root.join(name));
        let release = |name| std::fs::write(sandbox.root.join(name), "").unwrap();
        let lines = |a, b| (a..b).map(|n| format!("line {n}\n")).collect::<String>();
        let mut steps = vec![Step::Keep(log.clone())];
        steps.extend(begun(v2));
        steps.extend([
            says("head", "**Run"),
            wait("close"),
            says("head", " tests**"),
            wait("more"),
            says("tail", &lines(0, 22)),
            wait("grow"),
            says("tail", &lines(22, 52)),
            says("head", " checked"),
            wait("end"),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let path = added_agent(&sandbox, &steps);
        let tty = sandbox.root.join("tty");
        let begin = format!(
            "/usr/bin/tty >'{}'; unset NO_COLOR; export TERM=xterm TELMONI_ACP_V2={}; /bin/stty rows 20 cols 120",
            tty.display(),
            u8::from(v2)
        );
        let mut chat = Shown::start(&sandbox, &path, &begin, "chat");
        chat.until(&["› Fake"]);
        chat.press("go\n", &["**Run"]);
        assert!(chat.frame().contains("\x1b[0m**Run\x1b[K"));
        release("close");
        chat.until(&["tests**"]);
        let frame = chat.frame();
        assert!(frame.contains("Working"));
        assert!(frame.contains("\x1b[1m**Run tests**\x1b[0m"), "{frame:?}");
        release("more");
        chat.until(&["line 21"]);
        let bottom = |n| format!("\x1b[16;1H\x1b[36m│ \x1b[0mline {n}\x1b[K");
        assert!(chat.frame().contains(&bottom(21)));
        chat.press("draft\x1b[5~", &["PgDn · newer"]);
        let jump = "Jump to bottom (ctrl+end) ↓";
        let held = |frame: String| {
            assert!(frame.contains("\x1b[1m**Run tests**\x1b[0m"));
            assert!(frame.contains(&bottom(8)), "{frame:?}");
            assert!(frame.contains(jump));
            assert!(!frame.contains("line 51"));
            assert!(frame.contains("\x1b[18;1H\x1b[1;36m› \x1b[0mdraft\x1b7"));
        };
        held(chat.frame());
        chat.resize(&tty, "40", "60");
        assert!(chat.frame().contains("line 21"));
        chat.resize(&tty, "20", "120");
        held(chat.frame());
        release("grow");
        chat.until(&["checked"]);
        held(chat.frame());
        release("end");
        chat.until(&["Finished"]);
        held(chat.frame());
        chat.press(&"\x1b[6~".repeat(4), &["line 51"]);
        assert!(chat.frame().contains(&bottom(51)));
        chat.press("\x1b[D\x1b[5~\x1b[5~", &[jump]);
        chat.press("\x1b[1;5F", &["line 51"]);
        let frame = chat.frame();
        assert!(frame.contains(&bottom(51)) && !frame.contains(jump));
        assert!(frame.contains("draf\x1b7t"));
        chat.press("\x15", &[]);
        chat.quits();
        assert_eq!(prompts(&log), [["go"]]);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_screen_keeps_what_an_agent_says_once_its_turn_is_over() {
    use support::{Step, begun, over, says, update, within};
    for v2 in [false, true] {
        let sandbox = Sandbox::new();
        let late = sandbox.root.join("continue");
        let mut steps = begun(v2);
        steps.extend([
            within("elsewhere", says("m", "child")),
            update(
                "agent_thought_chunk",
                serde_json::json!({"messageId":"m","content":{"type":"text","text":"secret"}}),
            ),
            says("m", "On it.\n"),
            over(v2, 3, "end_turn"),
            wait_for_file(&late),
            says("late", "The answer is 42.\n"),
            Step::UntilInputCloses,
        ]);
        let path = added_agent(&sandbox, &steps);
        let begin = format!(
            "export TERM=xterm TELMONI_ACP_V2={}; /bin/stty rows 24 cols 120",
            u8::from(v2)
        );
        let mut chat = Shown::start(&sandbox, &path, &begin, "chat");
        chat.until(&["› Fake"]);
        chat.press("go\n", &["1 reply"]);
        std::fs::write(&late, "").unwrap();
        chat.until(&["The answer is 42."]);
        chat.press("/thread\n", &["2 replies"]);
        let check = |mut chat: Shown| {
            chat.press("\x07\t", &["Fake 2/2"]);
            chat.press(" \x1b[D ", &["Compare A and B"]);
            let both = chat.frame();
            for part in [
                "A  #3 Fake after turn",
                "│ The answer is 42.",
                "B  #2 Fake",
                "│ On it.",
            ] {
                assert_eq!(both.matches(part).count(), 1, "{both:?}");
            }
            assert!(!both.contains("secret") && !both.contains("child"));
            chat.press("\x07", &["2 replies"]);
            chat.quits();
        };
        check(chat);
        let mut chat = Shown::start(
            &sandbox,
            &path,
            &begin,
            &format!("resume {}", sandbox.held()),
        );
        chat.until(&["2 replies"]);
        check(chat);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_reopened_screen_can_compare_an_old_full_reply_with_a_partial_one() {
    use support::{Step, chunk, done, expect, opening_as, plant_agent};
    let sandbox = Sandbox::new();
    let named = |name| opening_as(name, serde_json::Value::Null);
    let long = format!("{}\nEND OF ORIGINAL", "x".repeat(1001));
    let mut steps = answering(
        &sandbox.root.join("kept"),
        named("Former"),
        &[&long, &long.replace("ORIGINAL", "SECOND"), "three"],
    );
    steps.pop();
    steps.extend([
        expect("four"),
        chunk("**partial words**"),
        done(6, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let asked = format!("one\n{}LASTWORD\nthree\nfour\n", "y ".repeat(200));
    let out = typed(&sandbox, &["chat"], &path, asked.as_bytes());
    assert!(out.status.success(), "{out:?}");
    let mut again = named("Renamed");
    again.push(Step::UntilInputCloses);
    plant_agent(&sandbox.root.join("bin/opencode"), &again);
    let id = sandbox.held();
    let begin = "unset NO_COLOR; export TERM=xterm; /bin/stty rows 48 cols 110";
    let mut chat = Shown::start(&sandbox, &path, begin, &format!("resume {id}"));
    chat.until(&["Renamed", "last 6", "4 replies"]);
    let excerpt = chat.frame();
    let styled = "\x1b[1m**partial words**\x1b[0m";
    assert!(excerpt.contains("/thread 3") && excerpt.contains("/thread 4"));
    assert!(!excerpt.contains("END OF ORIGINAL"));
    assert!(!excerpt.contains("END OF SECOND") && !excerpt.contains("LASTWORD"));
    assert!(excerpt.contains(styled));
    chat.press("\x07 \x1b[D\x1b[D\x1b[D \x1b[6~", &["Compare A and B"]);
    let both = chat.frame();
    for part in ["#8 ", "Former", "partial words", "#2 ", "END OF ORIGINAL"] {
        assert!(both.contains(part), "{both:?}");
    }
    assert!(both.contains(styled));
    assert_eq!(both.matches("Former").count(), 2);
    assert!(!both.contains("its turn ended"));
    chat.press("\x07", &["4 replies"]);
    chat.frame();
    let back = "\x1b[D";
    let keys = format!("\x0f{}", back.repeat(4));
    chat.press(&keys, &["Message · Former"]);
    assert!(chat.frame().contains("END OF SECOND"));
    chat.press(back, &["Message · You"]);
    assert!(chat.frame().contains("LASTWORD"));
    chat.press("\x0f", &["4 replies"]);
    chat.quits();
}

#[cfg(target_os = "linux")]
#[test]
fn the_screen_resumes_both_answers_and_the_scrolled_chat_after_a_queued_message() {
    use support::{Step, chunk, done, expect, opening, opening_as};
    for handoff in [false, true] {
        let sandbox = Sandbox::new();
        std::fs::write(sandbox.work().join("notes.md"), "notes").unwrap();
        let release = sandbox.root.join("continue");
        let mut steps = answering(
            &sandbox.root.join("first"),
            opening(),
            &["first answer", "second answer"],
        );
        steps.pop();
        let body = (0..60).map(|n| format!("line {n}\n")).collect::<String>();
        steps.extend([
            expect("third"),
            chunk(&body),
            wait_for_file(&release),
            done(5, "end_turn"),
        ]);
        if !handoff {
            steps.extend([
                expect("look at @notes.md"),
                chunk("delivered"),
                done(6, "end_turn"),
            ]);
        }
        steps.push(Step::UntilInputCloses);
        let path = added_agent(&sandbox, &steps);
        let other = answering(
            &sandbox.root.join("second"),
            opening_as("Other", serde_json::Value::Null),
            &["delivered"],
        );
        another_agent(&sandbox, &path, "other", &other);
        let mut chat = Shown::start(
            &sandbox,
            &path,
            "export TERM=xterm; /bin/stty rows 20 cols 120",
            "chat --agent opencode",
        );
        chat.until(&["› Fake"]);
        chat.press("first\nsecond\nthird\n", &["line 59", "2 replies"]);
        let queued = if handoff {
            "@other review\n"
        } else {
            "look at @notes.md\n"
        };
        chat.press(queued, &[]);
        chat.press("\x1b[5~", &["PgDn · newer"]);
        let drawn = chat.frame();
        let prefix = "\x1b[16;1H│ line ";
        let (_, row) = drawn.split_once(prefix).unwrap();
        let bottom = format!("{prefix}{}\x1b[K", row.split_once("\x1b[K").unwrap().0);
        chat.press("\x07 \x1b[D \x1b[D", &["* A  #4", "B  #2"]);
        std::fs::write(&release, "").unwrap();
        if handoff {
            chat.until(&["Send it to Other?", "Answer ›"]);
            let preview = chat.frame();
            assert!(
                preview.contains("  | review") && preview.contains("line 59"),
                "{preview:?}"
            );
            chat.types("yes\n", &[]);
        } else {
            chat.until(&["@notes.md is a file here"]);
            assert!(!chat.drawn.contains("delivered") && !chat.drawn.contains("look at @notes.md"));
        }
        chat.until(&["delivered", "back to replies"]);
        chat.press("\x07", &["* A  #4", "B  #2"]);
        chat.press("\x07", &[&bottom]);
        chat.quits();
    }
}

/// How the list tells of Fake and of Other: here, or next to get a message, and
/// that one of them can edit.
#[cfg(target_os = "linux")]
const LISTED: [&str; 5] = [
    "\x1b[36m● Fake\x1b[0m",
    "\x1b[1;36m› Fake\x1b[0m",
    "\x1b[35m● Other\x1b[0m",
    "\x1b[1;35m› Other\x1b[0m",
    "\x1b[1m ✎ can edit\x1b[0m",
];

/// A chat with Fake whose message `review it` to Other was cut short before it was
/// sent, the input ending as its question stood: the `PATH` it has, and its name.
#[cfg(target_os = "linux")]
fn handoff_cut_short(sandbox: &Sandbox) -> (String, String) {
    use support::{Step, opening_as};
    let path = added_agent(sandbox, &hello_agent());
    let mut other = opening_as("Other", serde_json::json!(null));
    other.push(Step::UntilInputCloses);
    another_agent(sandbox, &path, "other", &other);
    let said = b"hello\n@other review it\n";
    let begun = typed(sandbox, &["chat", "--agent", "opencode"], &path, said);
    let asked = stderr(&begun);
    assert!(asked.contains("? Send it to Other?"), "{asked}");
    (path, sandbox.held())
}

#[cfg(target_os = "linux")]
#[test]
fn the_screen_reopens_the_blocks_of_an_edited_retry() {
    use support::{
        Step, expect, opening, opening_as, opening_v2, over, plant_agent, prompts, says, state,
        taken,
    };
    for v2 in [false, true] {
        let sandbox = Sandbox::new();
        let (path, id) = handoff_cut_short(&sandbox);
        let log = sandbox.root.join("sent");
        let start = |name| {
            if v2 {
                opening_v2(name)
            } else {
                opening_as(name, serde_json::Value::Null)
            }
        };
        let mut fake = if v2 { opening_v2("Fake") } else { opening() };
        fake.push(Step::UntilInputCloses);
        plant_agent(&sandbox.root.join("bin/opencode"), &fake);
        let mut other = start("Other");
        other.extend([Step::Keep(log.clone()), expect("review it")]);
        if v2 {
            other.extend([taken(3, "u1"), state("running", None)]);
        }
        other.extend([
            says("m", "checked"),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        plant_agent(&sandbox.root.join("other"), &other);
        let begin = format!(
            "export TERM=xterm TELMONI_ACP_V2={}; /bin/stty rows 32 cols 120",
            u8::from(v2)
        );
        let resume = || Shown::start(&sandbox, &path, &begin, &format!("resume {id}"));
        let mut chat = resume();
        chat.until(&["/retry previews"]);
        chat.types("/retry\n", &["Answer › "]);
        chat.types("edit\n", &["change it in"]);
        let context = if v2 { "" } else { "first line\n\nlast line\n" };
        let file = sandbox
            .telmoni_dir()
            .join("chats")
            .join(format!("{id}.handover.md"));
        std::fs::write(file, context).unwrap();
        chat.types(
            "yes\n",
            &[if v2 {
                "nothing goes before"
            } else {
                "last line"
            }],
        );
        assert!(prompts(&log).is_empty());
        chat.types("yes\n", &["checked", "received"]);
        let sent = prompts(&log);
        assert_eq!(sent.len(), 1);
        let expected = if v2 {
            vec!["review it"]
        } else {
            vec![context, "review it"]
        };
        assert_eq!(sent[0], expected);
        let check = |mut chat: Shown| {
            let folded = chat.frame();
            let label = if v2 { "message only" } else { "edited context" };
            assert!(folded.contains(&format!("▸ Other · {label}")), "{folded:?}");
            assert!(!folded.contains("last line") && !folded.contains("Saved message:"));
            chat.press("\x0f\x1b[D", &["Hand-off"]);
            chat.frame();
            chat.press(" ", &["▾ Other", "  | review it"]);
            let detail = chat.frame();
            let quoted: Vec<_> = detail
                .split("\x1b[K")
                .filter_map(|row| row.split_once("  | ").map(|(_, s)| s))
                .collect();
            let blocks: Vec<_> = sent[0].iter().flat_map(|s| s.split('\n')).collect();
            assert_eq!(quoted, blocks, "{detail:?}");
            chat.press("\x0f", &["checked"]);
            chat.quits();
        };
        check(chat);
        let mut idle = start("Other");
        idle.push(Step::UntilInputCloses);
        plant_agent(&sandbox.root.join("other"), &idle);
        let mut chat = resume();
        chat.until(&["checked", "received"]);
        assert!(!chat.frame().contains("last handoff"));
        check(chat);
    }
}

// While an approved retry waits for the folder, which another chat has, the screen
// tells of the agent it is for, and of nobody who can edit. The message is sent once,
// and a later one to the agent before moves the chat as ever.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_tells_whom_a_retry_that_waits_for_the_folder_goes_to() {
    use support::{opening, opening_as, plant_agent, prompts};
    let sandbox = Sandbox::new();
    let (path, id) = handoff_cut_short(&sandbox);
    let [to_fake, to_other] = ["to-fake", "to-other"].map(|name| sandbox.root.join(name));
    let fake = answering(&to_fake, opening(), &["hi there"]);
    plant_agent(&sandbox.root.join("bin/opencode"), &fake);
    let other = opening_as("Other", serde_json::json!(null));
    let other = answering(&to_other, other, &["looks right"]);
    plant_agent(&sandbox.root.join("other"), &other);
    let [fake_here, fake_next, other_here, other_next, edits] = LISTED;

    let mut chat = Shown::new(&sandbox, &path, &format!("resume {id}"));
    chat.until(&["› Fake", "/retry previews"]);
    chat.types("/retry\n", &["no cancels the retry", "Answer › "]);
    let folder = take_folder(&sandbox);
    // The lock changes the idle roster while the question is still open.
    // Read that frame before checking every frame after approval.
    chat.until(&[&format!("{fake_next}   \x1b[35m○ Other\x1b[0m")]);
    chat.types("yes\n", &["Ctrl-C stops waiting)"]);
    let waits = format!("{fake_here}   {other_next}");
    chat.tells(&waits, "Other", "35");
    // It is looked at again a few times a second.
    std::thread::sleep(std::time::Duration::from_millis(500));
    chat.tells(&waits, "Other", "35");
    assert!(prompts(&to_other).is_empty());
    drop(folder);
    chat.until(&["(the folder is free: going on)", "looks right"]);
    let frames = chat.drawn.split("\x1b[?2026l");
    for frame in frames.take_while(|frame| !frame.contains("(the folder is free")) {
        assert!(!frame.contains("› Fake"), "{frame:?}");
        assert!(!frame.contains('✎'), "{frame:?}");
    }
    chat.tells(&format!("{waits}{edits}"), "Other", "35");
    let sent = prompts(&to_other);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].last().unwrap(), "review it");
    assert!(prompts(&to_fake).is_empty());

    chat.types("@opencode hello\n", &["? Send it to Fake?", "Answer › "]);
    chat.types("yes\n", &["hi there"]);
    let back = format!("{fake_next}{edits}   {other_here}");
    chat.tells(&back, "Fake", "36");
    chat.quits();
    let sent = prompts(&to_fake);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].last().unwrap(), "hello");
    assert_eq!(prompts(&to_other).len(), 1);
}

/// A retry approved but held up by another writer. Keep both agents' requests.
#[cfg(target_os = "linux")]
fn waiting_retry(sandbox: &Sandbox) -> (Shown, std::fs::File, [PathBuf; 2]) {
    use support::{opening_as, plant_agent};
    let (path, id) = handoff_cut_short(sandbox);
    let sent = ["to-fake", "to-other"].map(|name| sandbox.root.join(name));
    for (name, program, kept) in [
        ("Fake", "bin/opencode", &sent[0]),
        ("Other", "other", &sent[1]),
    ] {
        let agent = opening_as(name, provider_modes("usual"));
        plant_agent(&sandbox.root.join(program), &answering(kept, agent, &[]));
    }
    let mut chat = Shown::new(sandbox, &path, &format!("resume {id}"));
    chat.until(&["› Fake", "/retry previews"]);
    chat.types("/retry\n", &["no cancels the retry", "Answer › "]);
    let folder = take_folder(sandbox);
    chat.types("yes\n", &["Ctrl-C stops waiting)", "› Other"]);
    (chat, folder, sent)
}

#[cfg(target_os = "linux")]
fn only_opened(sent: [PathBuf; 2]) {
    for file in sent {
        let calls = support::kept(&file);
        let methods: Vec<_> = calls.iter().map(|call| &call["method"]).collect();
        assert_eq!(methods, ["initialize", "session/new"]);
    }
}

// Only Shift+Tab names a particular agent. A typed command behind it still
// needs the person's approval before it can change the other agent's mode.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_still_asks_about_input_behind_a_cancelled_mode_pick() {
    let sandbox = Sandbox::new();
    let (mut chat, _folder, sent) = waiting_retry(&sandbox);
    chat.types("\x1b[Z", &["Inspect"]);
    chat.types("/mode locked\nfollow up\n", &[]);
    chat.types("\x03", &["still Fake", "? Send it to Fake", "Answer ›"]);
    assert!(chat.drawn.contains("mode not changed"), "{:?}", chat.drawn);
    assert!(chat.drawn.contains("| /mode locked"), "{:?}", chat.drawn);
    assert!(chat.drawn.contains("| follow up"), "{:?}", chat.drawn);
    assert!(
        !chat.drawn.contains("/mode locked @other"),
        "{:?}",
        chat.drawn
    );
    chat.types("no\n", &["dropped: nothing was sent"]);
    chat.quits();
    only_opened(sent);
}

#[cfg(target_os = "linux")]
#[test]
fn the_screen_restores_the_recipient_before_quitting_a_waiting_retry() {
    let sandbox = Sandbox::new();
    let (chat, _folder, sent) = waiting_retry(&sandbox);
    let last = chat.quits();
    assert!(last.contains("(nothing was sent; still Fake)"), "{last:?}");
    let [_, fake_next, other_here, _, _] = LISTED;
    Shown::check_rows(&last, &format!("{fake_next}   {other_here}"), "Fake", "36");
    only_opened(sent);
}

// Whom a message waits to go to is not who can edit: that is the agent whose work
// it waits for, until that is over.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_tells_who_can_edit_apart_from_whom_a_retry_goes_to() {
    use serde_json::json;
    use support::{Step, chunk, done, expect, opening, opening_as, prompts, shell, update};
    let sandbox = Sandbox::new();
    let [to_other, stops, ends_it] =
        ["to-other", "stops", "ends-it"].map(|name| sandbox.root.join(name));
    support::fifo(&ends_it);
    let command = format!("/bin/cat '{}' >/dev/null &", ends_it.display());
    let mut fake = opening();
    fake.extend([
        expect(r#""text":"hello""#),
        chunk("hi there"),
        done(3, "end_turn"),
        expect(r#""text":"build""#),
        shell(&command),
        update(
            "tool_call",
            json!({ "toolCallId": "t1", "title": "Build", "kind": "execute",
                "status": "completed", "rawInput": { "command": command } }),
        ),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &fake);
    // It stops as the question stands, which cuts that message short.
    let mut other = opening_as("Other", json!(null));
    let waits = format!("until [ -e '{}' ]; do /bin/sleep .1; done", stops.display());
    other.push(shell(&waits));
    another_agent(&sandbox, &path, "other", &other);
    let [fake_here, _, _, other_next, edits] = LISTED;

    let mut chat = Shown::new(&sandbox, &path, "chat --agent opencode");
    chat.until(&["● Fake 1.0"]);
    chat.types("hello\n", &["hi there"]);
    chat.types("@other review it\n", &["? Send it to Other?"]);
    std::fs::write(&stops, "").unwrap();
    chat.until(&["still Fake"]);
    let other = opening_as("Other", json!(null));
    let other = answering(&to_other, other, &["looks right"]);
    support::plant_agent(&sandbox.root.join("other"), &other);
    chat.types("build\n", &["still has this going"]);
    chat.types("/retry\n", &["no cancels the retry", "Answer › "]);
    chat.types("yes\n", &["Ctrl-C stops waiting)"]);
    chat.tells(&format!("{fake_here}{edits}   {other_next}"), "Other", "35");
    assert!(prompts(&to_other).is_empty());
    std::fs::write(&ends_it, "\n").unwrap();
    chat.until(&["looks right"]);
    chat.tells(&format!("{fake_here}   {other_next}{edits}"), "Other", "35");
    chat.quits();
    assert_eq!(prompts(&to_other).len(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn the_interactive_screen_answers_by_id_and_restores_the_terminal() {
    use serde_json::json;
    use std::io::Write;
    use std::time::Duration;
    use support::{Step, chunk, done, expect, expect_all, opening};

    let sandbox = Sandbox::new();
    let request = |id: u64, command: &str| {
        Step::Send(json!({
            "jsonrpc":"2.0", "id":id, "method":"session/request_permission",
            "params":{"sessionId":"s1","toolCall":{"toolCallId":format!("tool{id}"),
            "title":command,"kind":"execute","rawInput":{"command":command}},
            "options":[{"optionId":"once","name":"Allow","kind":"allow_once"},
            {"optionId":"no","name":"Reject","kind":"reject_once"}]}
        }))
    };
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"café""#),
        chunk("Checking\u{1b}[2J now"),
        request(11, "make all"),
        request(12, "rm -rf out"),
        expect_all(&[r#""id":12"#, r#""optionId":"once""#]),
        expect_all(&[r#""id":11"#, r#""optionId":"no""#]),
        chunk("Finished both."),
        done(3, "end_turn"),
        expect(r#""text":"stop me""#),
        chunk("Waiting to stop."),
        expect(r#""method":"session/cancel""#),
        done(4, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let start = |command: &str| {
        // Dash also receives the terminal's Ctrl-C. Catch it in the shell so it
        // can check the terminal afterwards. The chat inherits no signal trap.
        let begin = "trap ':' INT; export TERM=xterm; /bin/stty rows 24 cols 92 || exit 1; \
                     before=$(/bin/stty -g) || exit 1";
        let line = format!(
            "{command}; status=$?; \
             after=$(/bin/stty -g) || exit 1; \
             printf '\\nexit=%s\\nbefore=%s\\nafter=%s\\n' \"$status\" \"$before\" \"$after\"; \
             test \"$before\" = \"$after\" && echo restored; exit \"$status\""
        );
        at_a_terminal_after(&sandbox, &path, begin, &line)
    };
    let restored = |chat| {
        let out = output_of(chat);
        let end = stdout(&out);
        assert!(out.status.success(), "{}\n{end}", out.status);
        assert!(end.contains("\x1b[?1049l"), "{end}");
        assert!(end.trim_end().ends_with("restored"), "{end}");
    };
    let mut chat = start("chat");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.as_ref().unwrap();
    let ready = read_until(screen, "Fake 1.0");
    assert!(ready.contains("\x1b[?1049h"), "{ready}");
    keys.write_all("cafex\x7f\x7fé\n".as_bytes()).unwrap();
    let first = drawn_until(screen, &["Tab · next", "? $ make all"]);
    assert!(
        first.contains("Checking[2J now") && !first.contains("\x1b[2J"),
        "{first}"
    );
    keys.write_all(b"\t").unwrap();
    let warned = ["? $ rm -rf out", "only yes, in full, allows it", "once)"];
    drawn_until(screen, &warned);
    std::thread::sleep(Duration::from_millis(600));
    keys.write_all(b"1\n").unwrap();
    read_until(screen, "Type yes in full");
    keys.write_all(b"yes\n").unwrap();
    drawn_until(
        screen,
        &["Permission 12 · answered · Allow", "? $ make all"],
    );
    std::thread::sleep(Duration::from_millis(600));
    keys.write_all(b"no\n").unwrap();
    read_until(screen, "Permission 11 · answered · Reject");
    read_until(screen, "Finished both.");
    keys.write_all(b"stop me\n").unwrap();
    read_until(screen, "Waiting to stop.");
    let again = "Ctrl-C again to exit";
    keys.write_all(b"\x03").unwrap();
    drawn_until(screen, &["(stopped)", again]);
    // It is over by itself, and with any key. The draft stays.
    drawn_until(screen, &["Enter · send"]);
    for (key, shown) in [
        ("h", "› h"),
        ("\x19", "Enter · send"),
        ("\x0c", "Enter · send"),
        ("\x1b", "Enter · send"),
        ("\x0f", "Ctrl-O back"),
        ("\x0f", "› h"),
        ("\x07", "Ctrl-G back"),
        ("\x07", "› h"),
    ] {
        keys.write_all(b"\x03").unwrap();
        drawn_until(screen, &[again]);
        keys.write_all(key.as_bytes()).unwrap();
        drawn_until(screen, &[shown]);
    }
    keys.write_all(b"\x03").unwrap();
    drawn_until(screen, &[again]);
    keys.write_all(b"\x03").unwrap();
    restored(chat);

    let mut reopened = opening();
    reopened.push(Step::UntilInputCloses);
    support::plant_agent(&sandbox.root.join("bin/opencode"), &reopened);
    let id = sandbox.held();
    let mut chat = start(&format!("resume {id}"));
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.as_ref().unwrap();
    read_until(screen, "Finished both.");
    keys.write_all(b"\x04").unwrap();
    restored(chat);

    let begin = "export TERM=xterm; /bin/stty rows 24 cols 92";
    let mut lines = at_a_terminal_after(&sandbox, &path, begin, &format!("resume {id} --lines"));
    let screen = lines.stdout.as_ref().unwrap();
    let shown = read_until(screen, "Finished both.") + &read_until(screen, "> ");
    assert!(!shown.contains("\x1b[?1049h"), "{shown:?}");
    lines.stdin.as_mut().unwrap().write_all(b"/quit\n").unwrap();
    assert!(output_of(lines).status.success());

    // The provider forced this stop. The person hasn't pressed Ctrl-C yet.
    configure_review(&sandbox, "opencode", "locked");
    let mut agent = support::opening_offering(provider_modes("locked"));
    agent.extend([
        expect("session/prompt"),
        support::update(
            "config_option_update",
            json!({"configOptions":provider_modes("usual")}),
        ),
        expect("session/cancel"),
        Step::UntilInputCloses,
    ]);
    support::plant_agent(&sandbox.root.join("bin/opencode"), &agent);
    let mut chat = Shown::new(&sandbox, &path, "");
    chat.until(&["Fake 1.0"]);
    chat.press("/reviewer look\n", &["Answer ›"]);
    chat.types("yes\n", &["provider review mode lost"]);
    chat.press("\x03", &[again]);
    chat.press("\x03", &[]);
    assert!(ended_within(&mut chat.chat, PATIENCE).is_some_and(|s| s.success()));
}

// A chat stopped and gone on with, as by Ctrl-Z and `fg`, has the keys again:
// the shell between has set the terminal as it has it.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_takes_the_terminal_again_once_it_goes_on() {
    use std::io::Write;
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let (tty, id) = (sandbox.root.join("tty"), sandbox.root.join("id"));
    let begin = format!(
        "/usr/bin/tty >'{}'; echo $$ >'{}'; export TERM=xterm; \
         /bin/stty rows 24 cols 90",
        tty.display(),
        id.display()
    );
    let mut chat = at_a_terminal_after(&sandbox, &path, &begin, "chat");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    read_until(&screen, "● Fake 1.0");
    read_until(&screen, "\x1b[?2026l");
    let [tty, id] = [tty, id].map(|held| std::fs::read_to_string(held).unwrap());
    let set = Command::new("/bin/stty")
        .args(["-F", tty.trim(), "sane"])
        .status();
    assert!(set.unwrap().success());
    let sent = Command::new("/bin/kill")
        .args(["-CONT", "--", &format!("-{}", id.trim())])
        .status();
    assert!(sent.unwrap().success());
    read_until(&screen, "\x1b[H\x1b[J");
    keys.write_all(b"x").unwrap();
    read_until(&screen, "› x\x1b7");
    keys.write_all(b"\x15/quit\n").unwrap();
    let ended = ended_within(&mut chat, PATIENCE);
    assert!(ended.is_some_and(|status| status.success()));
}

// Ctrl-\ gives the terminal back too. It ends the chat as being told to end
// does, its turn kept as far as it went. Pressed again it ends one that is
// held up, here by a Git that waits for its settings, without waiting for it.
#[cfg(target_os = "linux")]
#[test]
fn the_quit_key_ends_the_screen_and_restores_the_terminal() {
    use std::io::Write;
    use std::time::Duration;
    use support::{Step, chunk, expect, opening};

    // The shell has the key as well, and goes on to look at the terminal.
    let start = |sandbox: &Sandbox, path: &str, more: &str| {
        let begin = format!(
            "trap ':' QUIT; export TERM=xterm{more}; /bin/stty rows 24 cols 92 || exit 1; \
             before=$(/bin/stty -g) || exit 1"
        );
        let line = "chat; status=$?; after=$(/bin/stty -g) || exit 1; \
                    test \"$before\" = \"$after\" && echo \"restored $status\"";
        at_a_terminal_after(sandbox, path, &begin, line)
    };
    let restored = |mut chat: std::process::Child, status: &str| {
        let screen = chat.stdout.take().unwrap();
        // The last thing drawn is that the screen is left.
        let left = read_until(&screen, "\x1b[?1049l");
        let after = read_until(&screen, &format!("restored {status}\r\n"));
        assert!(!after.contains('\x1b'), "{left}{after}");
        let ended = ended_within(&mut chat, Duration::from_secs(8));
        assert_eq!(ended.and_then(|status| status.code()), Some(0));
    };

    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"begin""#),
        chunk("half of it\n"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut chat = start(&sandbox, &path, "");
    let mut keys = chat.stdin.take().unwrap();
    read_until(chat.stdout.as_ref().unwrap(), "Fake 1.0");
    keys.write_all(b"begin\n").unwrap();
    read_until(chat.stdout.as_ref().unwrap(), "half of it");
    keys.write_all(b"\x1c").unwrap();
    restored(chat, "0");
    let mut again = opening();
    again.push(Step::UntilInputCloses);
    support::plant_agent(&sandbox.root.join("bin").join("opencode"), &again);
    let reopened = typed(&sandbox, &["resume", &sandbox.held()], &path, b"");
    assert!(stdout(&reopened).contains("half of it"), "{reopened:?}");

    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let path = added_agent(&sandbox, &steps);
    let made = Command::new("/usr/bin/git")
        .args(["init", "-q"])
        .current_dir(sandbox.work())
        .env_clear()
        .env("HOME", sandbox.home())
        .status();
    assert!(made.unwrap().success());
    let settings = sandbox.root.join("settings");
    support::fifo(&settings);
    let more = format!(" GIT_CONFIG_GLOBAL='{}'", settings.display());
    let mut chat = start(&sandbox, &path, &more);
    let mut keys = chat.stdin.take().unwrap();
    read_until(chat.stdout.as_ref().unwrap(), "\x1b[?1049h");
    keys.write_all(b"begin\n").unwrap();
    // Opens once Git is there to read it, which then waits for its end.
    let held_up = std::fs::File::options().write(true).open(&settings);
    keys.write_all(b"\x1c").unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(chat.try_wait().unwrap().is_none(), "nothing held it up");
    keys.write_all(b"\x1c").unwrap();
    restored(chat, "1");
    drop(held_up);
}
