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

/// An executable file at `path`, its folders made.
fn plant_executable(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

// `agent scan` finds a PATH agent and two ACP editor installs, from an
// archive and npm. It skips agents an editor never installed and paths leading
// outside its folder; add, list and remove keep the chosen ids in config.json
// beside the other settings.
#[test]
fn agent_commands_find_add_list_and_remove() {
    let sandbox = Sandbox::new();
    let bin = sandbox.root.join("bin");
    plant_executable(&bin.join("opencode"));
    let path = bin.to_str().unwrap();

    let data = if cfg!(target_os = "macos") {
        sandbox.home().join("Library").join("Application Support")
    } else {
        sandbox.home().join(".local").join("share")
    };
    let registry = data.join("first-editor/external_agents/registry");
    let build = serde_json::json!({ "cmd": "./claude-agent-acp" });
    let escape = serde_json::json!({ "cmd": "../../outside" });
    let platforms = |build: &serde_json::Value| {
        [
            "darwin-aarch64",
            "darwin-x86_64",
            "linux-aarch64",
            "linux-x86_64",
        ]
        .into_iter()
        .map(|platform| (platform.to_owned(), build.clone()))
        .collect::<serde_json::Map<_, _>>()
    };
    let listed = serde_json::json!({ "agents": [
        { "id": "claude-acp", "name": "Claude Agent",
          "distribution": { "binary": platforms(&build) } },
        { "id": "codex-acp", "name": "Codex",
          "distribution": { "npx": { "package": "@agentclientprotocol/codex-acp@2.13.0" } } },
        { "id": "goose", "name": "goose",
          "distribution": { "binary": platforms(&serde_json::json!({ "cmd": "./goose" })) } },
        { "id": "escape", "name": "Escape",
          "distribution": { "binary": platforms(&escape) } },
        { "id": "../outside", "name": "Bad id",
          "distribution": { "binary": platforms(&build) } },
    ]});
    std::fs::create_dir_all(&registry).unwrap();
    std::fs::write(registry.join("registry.json"), listed.to_string()).unwrap();
    plant_executable(&registry.join("claude-acp/v_0.114.0_aa_bb/claude-agent-acp"));
    plant_executable(&registry.join("outside"));
    plant_executable(&registry.join("escape/v_1.0.0_aa_bb/placeholder"));
    let other = data.join("another-editor/external_agents/registry");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("registry.json"), listed.to_string()).unwrap();
    let modules = other.join("npx/codex-acp/node_modules");
    plant_executable(&modules.join(".bin/codex-acp"));
    let package = modules.join("@agentclientprotocol/codex-acp");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("package.json"),
        r#"{"version":"2.13.0","bin":{"codex-acp":"dist/index.js"}}"#,
    )
    .unwrap();

    let scan = sandbox.run(&["agent", "scan"], &[("PATH", path)]);
    assert!(scan.status.success(), "{}", stderr(&scan));
    let found = stdout(&scan);
    let rows: Vec<&str> = found
        .lines()
        .filter(|line| line.starts_with("  "))
        .collect();
    assert_eq!(rows.len(), 3, "{found}");
    assert!(
        rows[0].starts_with("  claude-acp  Claude Agent  0.114.0  -  ACP editor  "),
        "{found}"
    );
    // On macOS the folder's name has a space, so the path is quoted.
    assert!(
        rows[0]
            .trim_end_matches('\'')
            .ends_with("/claude-acp/v_0.114.0_aa_bb/claude-agent-acp"),
        "{found}"
    );
    assert!(
        rows[1].starts_with("  codex-acp   Codex         2.13.0   -  ACP editor  "),
        "{found}"
    );
    assert!(
        rows[2].starts_with("  opencode    OpenCode               -  PATH        "),
        "{found}"
    );
    assert!(rows[2].ends_with("/bin/opencode acp"), "{found}");

    // A relative PATH entry is the working directory's, and is not searched.
    plant_executable(&sandbox.work().join("goose"));
    let relative = sandbox.run(&["agent", "scan"], &[("PATH", ".")]);
    assert!(
        !stdout(&relative).contains("goose"),
        "{}",
        stdout(&relative)
    );

    let config = sandbox.telmoni_dir().join("config.json");
    let added = sandbox.run(&["agent", "add", "codex-acp"], &[("PATH", path)]);
    assert_eq!(stdout(&added), "✓ Added codex-acp (Codex)\n");
    let again = sandbox.run(&["agent", "add", "codex-acp"], &[("PATH", path)]);
    assert_eq!(stdout(&again), "codex-acp is already added\n");
    let unknown = sandbox.run(&["agent", "add", "goose"], &[("PATH", path)]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(stderr(&unknown).contains("no agent `goose` found on this machine"));

    // A setting this version does not know is kept.
    let mut saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    saved["output_format"] = "json".into();
    std::fs::write(&config, saved.to_string()).unwrap();
    let again = sandbox.run(&["agent", "add", "opencode"], &[("PATH", path)]);
    assert!(again.status.success(), "{}", stderr(&again));
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert_eq!(
        saved["agents"],
        serde_json::json!(["codex-acp", "opencode"])
    );
    assert_eq!(saved["output_format"], "json");
    assert!(
        sandbox
            .run(&["agent", "remove", "opencode"], &[])
            .status
            .success()
    );

    let rescan = stdout(&sandbox.run(&["agent", "scan"], &[("PATH", path)]));
    assert!(
        rescan.contains("  codex-acp   Codex         2.13.0   added  ACP editor  "),
        "{rescan}"
    );

    // Listed with nothing to find it by, the agent is named as gone.
    let list = stdout(&sandbox.run(&["agent", "list"], &[("PATH", path)]));
    assert!(
        list.contains("  codex-acp  Codex  2.13.0  not usable  ACP editor  ")
            && list.contains("the agent stopped before it answered"),
        "{list}"
    );
    std::fs::remove_file(modules.join(".bin/codex-acp")).unwrap();
    let gone = stdout(&sandbox.run(&["agent", "list"], &[("PATH", path)]));
    assert!(
        gone.contains("codex-acp") && gone.contains("no longer found on this machine"),
        "{gone}"
    );

    let removed = sandbox.run(&["agent", "remove", "codex-acp"], &[]);
    assert_eq!(stdout(&removed), "✓ Removed codex-acp\n");
    let twice = sandbox.run(&["agent", "remove", "codex-acp"], &[]);
    assert_eq!(twice.status.code(), Some(1));
    assert!(stderr(&twice).contains("is not one of your agents"));
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert!(saved.get("agents").is_none(), "{saved}");
    let empty = stdout(&sandbox.run(&["agent", "list"], &[]));
    assert!(empty.starts_with("No agents added."), "{empty}");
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

// `chat` starts the first agent added, with its arguments, in the working
// directory, sends what is typed and prints what comes back; with no agent
// added, or one named that was not, it says how to add one.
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

    for args in [&["chat"][..], &["chat", "--agent", "opencode"]] {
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

// A chat needs no server and no sign-in: neither a wrong address for one nor
// saved sign-ins that cannot be read stop it, and only a command that uses a
// server says what is wrong with either.
#[test]
fn nothing_about_a_server_stops_a_chat() {
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    std::fs::write(sandbox.telmoni_dir().join("credentials.json"), "{").unwrap();
    for host in ["", "not a host", "http://telmoni.example.com"] {
        let env = [("PATH", path.as_str()), ("TELMONI_HOST", host)];
        let out = typed_to(sandbox.command(&["chat"], &env), b"hello\n");
        assert_eq!(stdout(&out), "Fake 1.0\nhi there\n", "{}", stderr(&out));
        for args in [&["agent", "list"][..], &["resume"]] {
            let out = sandbox.run(args, &env);
            assert!(out.status.success(), "{args:?}: {}", stderr(&out));
        }
        let refused = sandbox.run(&["whoami"], &env);
        assert_eq!(refused.status.code(), Some(2), "{host:?}");
        assert!(
            stderr(&refused).contains(&format!("invalid value '{host}' for '--host <HOST>'")),
            "{}",
            stderr(&refused)
        );
    }
    let unread = sandbox.run(&["whoami"], &[]);
    assert_eq!(unread.status.code(), Some(1));
    assert!(
        stderr(&unread).contains("credentials.json is not valid"),
        "{}",
        stderr(&unread)
    );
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

// A chat whose reader goes away in a turn, as `head` does, ends quietly, and
// keeps that turn as far as it went.
#[test]
fn a_chat_nobody_reads_any_more_keeps_the_turn_it_ends_in() {
    use std::io::{BufRead as _, Write as _};
    use std::process::Stdio;
    use support::{Step, chunk, expect, opening, shell};
    let sandbox = Sandbox::new();
    let gone = sandbox.root.join("gone");
    support::fifo(&gone);
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"hello""#),
        chunk("first\n"),
        // Says more only once nobody reads it: ⚠ a program that another test
        // starts as the reader goes has its end of the pipe too, for a moment.
        shell(&format!(
            "read -r line <'{}'; /bin/sleep 0.3",
            gone.display()
        )),
        chunk("second\n"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut chat = sandbox
        .command(&["chat"], &[("PATH", &path)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut typed = chat.stdin.take().unwrap();
    typed.write_all(b"hello\n").unwrap();
    let mut drawn = std::io::BufReader::new(chat.stdout.take().unwrap()).lines();
    while drawn.next().unwrap().unwrap() != "first" {}
    drop(drawn);
    std::fs::write(&gone, "\n").unwrap();
    let out = output_of(chat);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stderr(&out), "");
    let chats = sandbox.telmoni_dir().join("chats");
    let mut kept = std::fs::read_dir(chats)
        .unwrap()
        .map(|file| file.unwrap().path());
    let record = kept
        .find(|file| file.extension().is_some_and(|end| end == "jsonl"))
        .unwrap();
    let record = std::fs::read_to_string(record).unwrap();
    let turn: serde_json::Value = serde_json::from_str(record.lines().last().unwrap()).unwrap();
    assert_eq!(turn["text"], "first\nsecond\n", "{record}");
    assert_eq!(turn["stopped"], "error: the chat was ended");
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

// A byte typed that is no text does not end the chat: its line is sent with
// the byte replaced, and the next line after it.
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

/// What the screen draws until all of `parts` were in it, to the end of that
/// frame. ⚠ Only what changed is drawn: which of them comes first, and whether in
/// one frame, depends on how fast all this goes.
#[cfg(target_os = "linux")]
fn drawn_until(screen: &impl std::os::fd::AsFd, parts: &[&str]) -> String {
    let mut drawn = String::new();
    while !parts.iter().all(|part| drawn.contains(part)) {
        drawn.push_str(&read_until(screen, "\x1b[?2026l"));
    }
    drawn
}

/// Reads `from` until what has been read ends with `text`, and fails where
/// that has not come in `PATIENCE`.
fn read_until(from: &impl std::os::fd::AsFd, text: &str) -> String {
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
                String::from_utf8_lossy(&read)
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

// Ctrl-C during a turn stops the turn and leaves the chat open; a second,
// with no turn in hand, ends the chat with exit 0. The agent never gets the
// signal itself: it is told through the protocol.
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
    let drawn = chat.stdout.take().unwrap();
    let interrupt = |chat: &std::process::Child| {
        let sent = Command::new("/bin/kill")
            .args(["-INT", &chat.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
    };
    typed.write_all(b"go\n").unwrap();
    read_until(&drawn, "working\n");
    interrupt(&chat);
    read_until(&drawn, "(stopped)\n");
    interrupt(&chat);
    let ended = ended_within(&mut chat, PATIENCE);
    assert_eq!(ended.and_then(|status| status.code()), Some(0));
    drop(typed);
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

#[test]
fn agent_list_negotiates_each_agents_protocol_and_reports_its_release_separately() {
    use serde_json::json;
    use support::{Step, expect, kept, plant_agent};
    let sandbox = Sandbox::new();
    let sent = sandbox.root.join("sent");
    let path = added_agent(
        &sandbox,
        &[
            Step::Keep(sent.clone()),
            expect(r#""method":"initialize""#),
            Step::Send(json!({"jsonrpc":"2.0","id":1,"result":{
                "protocolVersion":2, "info":{"name":"Example","version":"1.7"},
                "agentInfo":{"version":"wrong"},
                "capabilities":{"auth":{"status":{}},"session":{
                    "options":{}, "delete":{}, "title":null, "additionalDirectories":{},
                    "systemPrompt":{"mode":{"override":{}}},
                    "prompt":{"audio":{},"image":true,"embeddedContext":{"_meta":{"account":"private"}}},
                    "mcp":{"stdio":true,"http":{},"sse":{}}
                }},
                "agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true}},
                "authMethods":[{"methodId":"login","type":"agent","name":"Use the app"}]
            }})),
            expect(r#""method":"auth/status""#),
            Step::Send(json!({"jsonrpc":"2.0","id":2,"result":{"state":"unauthenticated"}})),
            expect(r#""method":"session/options""#),
            Step::Send(json!({"jsonrpc":"2.0","id":3,"result":{"configOptions":[
                {"configId":"which","category":"model","type":"select","name":"Model",
                  "currentValue":"abc","options":[{"value":"abc","name":"Example"}]},
                {"configId":"how","category":"mode","type":"select","name":"Mode",
                  "currentValue":"ask","options":[{"value":"ask","name":"Ask"}]}
            ]}})),
            Step::UntilInputCloses,
        ],
    );
    let legacy = sandbox.root.join("legacy");
    let old_sent = sandbox.root.join("old-sent");
    plant_agent(
        &legacy,
        &[
            Step::Keep(old_sent.clone()),
            expect(r#""protocolVersion":2"#),
            Step::Send(json!({"jsonrpc":"2.0","id":1,"result":{
                "protocolVersion":1, "agentInfo":{"name":"Legacy","version":"2.5"},
                "capabilities":{"auth":{"status":{}},"session":{"options":{}}},
                "agentCapabilities":{
                    "auth":{"status":true}, "loadSession":true,
                    "sessionCapabilities":{"options":true,"list":{},"resume":false,"title":{}},
                    "promptCapabilities":{"image":true,"audio":{},"embeddedContext":"true"},
                    "mcpCapabilities":{"http":false,"sse":true}
                }
            }})),
            Step::UntilInputCloses,
        ],
    );
    let env = [("PATH", path.as_str()), ("TELMONI_ACP_V2", "1")];
    let added = sandbox.run(
        &[
            "agent",
            "add",
            "legacy",
            "--command",
            legacy.to_str().unwrap(),
        ],
        &env,
    );
    assert!(added.status.success(), "{}", stderr(&added));
    let out = sandbox.run(&["agent", "list", "--json"], &env);
    assert!(out.status.success(), "{}", stderr(&out));
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let agents = data["agents"].as_array().unwrap();
    let current = agents
        .iter()
        .find(|agent| agent["id"] == "opencode")
        .unwrap();
    let old = agents.iter().find(|agent| agent["id"] == "legacy").unwrap();
    assert_eq!(old["protocolVersion"], 1);
    assert_eq!(old["version"], "2.5");
    assert_eq!(
        old["capabilities"],
        json!({
            "sessions":true, "authStatus":false, "sessionOptions":false,
            "loadSession":true, "listSessions":true, "resumeSession":false, "closeSession":false,
            "deleteSession":false, "sessionTitle":true, "additionalDirectories":false,
            "systemPrompt":false, "overrideSystemPrompt":false,
            "image":true, "audio":false, "embeddedContext":false,
            "mcpStdio":true, "mcpHttp":false, "mcpSse":true
        })
    );
    assert_eq!(kept(&old_sent).len(), 1);
    assert_eq!(
        old["signInProblem"],
        "the agent does not support sign-in checks (auth/status)"
    );
    assert_eq!(
        old["modelsProblem"],
        "the agent does not support listing choices before a chat (session/options)"
    );
    assert_eq!(old["modelsProblem"], old["modesProblem"]);
    assert!(old["problem"].is_null());
    assert_eq!(current["protocolVersion"], 2);
    assert_eq!(current["version"], "1.7");
    assert_eq!(
        current["capabilities"],
        json!({
            "sessions":true, "authStatus":true, "sessionOptions":true,
            "loadSession":false, "listSessions":true, "resumeSession":true, "closeSession":true,
            "deleteSession":true, "sessionTitle":false, "additionalDirectories":true,
            "systemPrompt":true, "overrideSystemPrompt":true,
            "image":false, "audio":true, "embeddedContext":true,
            "mcpStdio":false, "mcpHttp":true, "mcpSse":false
        })
    );
    assert!(!stdout(&out).contains("private"));
    for key in ["signInProblem", "modelsProblem", "modesProblem"] {
        assert!(current.get(key).unwrap().is_null(), "{current}");
    }
    assert_eq!(current["signInWith"], "Use the app");
    assert_eq!(current["model"], "abc");
    assert_eq!(current["mode"], "ask");
    let requests = kept(&sent);
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0]["params"]["protocolVersion"], 2);
    let listed = stdout(&sandbox.run(&["agent", "list"], &env));
    assert!(
        listed.contains("ACP v1 · agent inputs: text, images · sessions: new, list, load, title"),
        "{listed}"
    );
    assert!(listed.contains("ACP v2 · agent inputs: text, audio, embedded context · sessions: new, list, resume, close, delete"), "{listed}");
    assert!(
        listed
            .contains("models and modes: the agent does not support listing choices before a chat (session/options)"),
        "{listed}"
    );
    assert!(
        listed.contains("Try /model and /mode in a chat."),
        "{listed}"
    );
    assert!(!listed.contains("private"));
}

#[test]
fn agent_list_keeps_initialize_error_details_on_the_terminal() {
    use serde_json::json;
    use support::{Step, expect};
    for (code, problem) in [
        (
            Some(-32603),
            "the agent refused initialize (JSON-RPC -32603)",
        ),
        (Some(-32000), "the agent is not signed in"),
        (None, "the agent gave no valid answer to initialize"),
    ] {
        let sandbox = Sandbox::new();
        let path = added_agent(
            &sandbox,
            &[
                expect(r#""method":"initialize""#),
                Step::Send(json!({"jsonrpc":"2.0","id":1,"error":{
                    "code":code,"message":"Private account owner@example.com",
                    "data":{"details":"token for person@example.org expired"}
                }})),
                Step::UntilInputCloses,
            ],
        );
        let env = [("PATH", path.as_str())];
        let listed = stdout(&sandbox.run(&["agent", "list"], &env));
        assert!(
            listed.contains(
                "Private account owner@example.com: token for person@example.org expired"
            ),
            "{listed}"
        );
        for found in [true, false] {
            if !found {
                std::fs::remove_file(Path::new(&path).join("opencode")).unwrap();
            }
            let out = sandbox.run(&["agent", "list", "--json"], &env);
            assert!(out.status.success(), "{}", stderr(&out));
            let data = stdout(&out);
            for private in [
                "Private account",
                "owner@example.com",
                "token for",
                "person@example.org",
            ] {
                assert!(!data.contains(private), "{data}");
            }
            let data: serde_json::Value = serde_json::from_str(&data).unwrap();
            let agent = &data["agents"][0];
            assert_eq!(agent["found"], found);
            assert_eq!(agent["problem"], json!(found.then_some(problem)));
            for key in [
                "capabilities",
                "signInProblem",
                "modelsProblem",
                "modesProblem",
            ] {
                assert!(agent.get(key).unwrap().is_null(), "{agent}");
            }
        }
    }
}

#[test]
fn agent_list_explains_failed_checks_without_showing_private_errors() {
    use serde_json::json;
    use support::{Step, expect};
    for (code, state, why) in [
        (
            -32603,
            "unknown",
            "the agent refused session/options (JSON-RPC -32603)",
        ),
        (
            -32000,
            "signedOut",
            "the agent requires sign-in for session/options (JSON-RPC -32000)",
        ),
    ] {
        let sandbox = Sandbox::new();
        let refusal = |id, code| {
            Step::Send(json!({"jsonrpc":"2.0","id":id,
            "error":{"code":code,"message":"private account","data":{"details":"person@example.com"}}}))
        };
        let path = added_agent(
            &sandbox,
            &[
                expect(r#""method":"initialize""#),
                Step::Send(json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,
                    "agentCapabilities":{"auth":{"status":{}},"sessionCapabilities":{"options":{}}}
                }})),
                expect(r#""method":"auth/status""#),
                refusal(2, -32601),
                expect(r#""method":"session/options""#),
                refusal(3, code),
                Step::UntilInputCloses,
            ],
        );
        let env = [("PATH", path.as_str())];
        let listed = stdout(&sandbox.run(&["agent", "list"], &env));
        let data = stdout(&sandbox.run(&["agent", "list", "--json"], &env));
        for output in [&listed, &data] {
            assert!(
                !output.contains("private account") && !output.contains("example.com"),
                "{output}"
            );
        }
        let data: serde_json::Value = serde_json::from_str(&data).unwrap();
        let agent = &data["agents"][0];
        assert_eq!(agent["capabilities"]["sessionOptions"], true);
        assert_eq!(agent["signIn"], state);
        assert!(agent["problem"].is_null());
        assert_eq!(agent["modelsProblem"], why);
        assert_eq!(agent["modesProblem"], why);
        assert!(
            listed.contains(&format!("models and modes: {why}")),
            "{listed}"
        );
        if state == "unknown" {
            assert_eq!(
                agent["signInProblem"],
                "the agent does not implement auth/status (JSON-RPC -32601)"
            );
            assert!(
                listed.contains(
                    "sign-in: the agent does not implement auth/status (JSON-RPC -32601)"
                ),
                "{listed}"
            );
        } else {
            assert!(agent["signInProblem"].is_null());
            assert!(
                !listed.contains("Try /model and /mode in a chat."),
                "{listed}"
            );
            assert!(
                listed.contains("sign in with the agent's own program"),
                "{listed}"
            );
        }
    }
}

// ACP v2 is in preview: it is offered only where the person turned it on, to
// every agent and by every command that starts one.
#[test]
fn acp_v2_is_offered_only_where_it_is_turned_on() {
    use support::{kept, opening, opening_as};
    let sandbox = Sandbox::new();
    let sent = ["to-first", "to-second"].map(|name| sandbox.root.join(name));
    let path = added_agent(&sandbox, &answering(&sent[0], opening(), &["one"]));
    let other = opening_as("Other", serde_json::Value::Null);
    another_agent(
        &sandbox,
        &path,
        "other",
        &answering(&sent[1], other, &["two"]),
    );
    let chat = &b"first\n/other second\nyes\n"[..];
    for (set, version) in [(None, 1), (Some(""), 1), (Some("0"), 1), (Some("1"), 2)] {
        for (args, input) in [(&["agent", "list"][..], &b""[..]), (&["chat"], chat)] {
            for file in &sent {
                let _ = std::fs::remove_file(file);
            }
            let mut env = vec![("PATH", path.as_str())];
            env.extend(set.map(|set| ("TELMONI_ACP_V2", set)));
            let out = typed_to(sandbox.command(args, &env), input);
            assert!(out.status.success(), "{}", stderr(&out));
            for file in &sent {
                let first = &kept(file)[0];
                assert_eq!(first["method"], "initialize", "{first}");
                let offered = &first["params"]["protocolVersion"];
                assert_eq!(offered, version, "{set:?} {args:?}: {first}");
            }
        }
    }
}

// One agent can be held to one version, whatever is offered to the others: the
// listing and the chat offer it that alone, and say so where it will not have
// it. What was set goes with the agent, and is kept nowhere else.
#[test]
fn one_agent_can_be_held_to_one_version_of_the_protocol() {
    use serde_json::{Value, json};
    use support::{kept, opening, opening_as};
    let sandbox = Sandbox::new();
    let sent = ["to-first", "to-second"].map(|name| sandbox.root.join(name));
    let path = added_agent(&sandbox, &answering(&sent[0], opening(), &["one"]));
    let other = opening_as("Other", Value::Null);
    another_agent(
        &sandbox,
        &path,
        "other",
        &answering(&sent[1], other, &["two"]),
    );
    let config = sandbox.telmoni_dir().join("config.json");
    let settings =
        || -> Value { serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap() };
    let before = settings();
    let set = |id: &str, version: &str| sandbox.run(&["agent", "protocol", id, version], &[]);
    // What each agent was offered, and all that came back: both agents speak v1.
    let offers = |args: &[&str], input: &[u8], v2: &str| {
        for file in &sent {
            let _ = std::fs::remove_file(file);
        }
        let env = [("PATH", path.as_str()), ("TELMONI_ACP_V2", v2)];
        let out = typed_to(sandbox.command(args, &env), input);
        let offered = sent.each_ref().map(|file| {
            let all: Vec<Value> = if file.exists() {
                kept(file)
            } else {
                Vec::new()
            };
            let first = all.iter().filter(|said| said["method"] == "initialize");
            let versions = first.map(|said| said["params"]["protocolVersion"].as_u64().unwrap());
            versions.collect::<Vec<_>>()
        });
        (offered, out)
    };
    let listing = ["agent", "list", "--json"];
    let chat = &b"first\n/other second\nyes\n"[..];

    let out = set("other", "v1");
    assert_eq!(
        stdout(&out),
        "✓ other uses ACP v1 and no other\n",
        "{}",
        stderr(&out)
    );
    assert_eq!(settings()["agent_protocols"], json!({ "other": "v1" }));
    for (args, input) in [(&listing[..], &b""[..]), (&["chat"], chat)] {
        let (offered, out) = offers(args, input, "1");
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(offered, [vec![2], vec![1]], "{args:?}");
    }
    let listed = stdout(&offers(&["agent", "list"], b"", "1").1);
    let versions: Vec<_> = listed
        .lines()
        .filter(|line| line.contains("ACP v"))
        .collect();
    assert_eq!(versions.len(), 2, "{listed}");
    assert!(versions[0].contains("ACP v1 · agent inputs"), "{listed}");
    assert!(
        versions[1].contains("ACP v1, set by you · agent inputs"),
        "{listed}"
    );

    // Held to v2, it is offered that though v2 is turned on for none.
    let out = set("other", "v2");
    assert_eq!(
        stdout(&out),
        "✓ other uses ACP v2 and no other\n",
        "{}",
        stderr(&out)
    );
    let (offered, out) = offers(&listing, b"", "");
    assert_eq!(offered, [vec![1], vec![2]]);
    let listed: Value = serde_json::from_slice(&out.stdout).unwrap();
    let why = "the agent does not speak ACP v2, the only version you set for it: \
               telmoni agent protocol changes that";
    let of = |at: usize, key: &str| listed["agents"][at][key].clone();
    assert_eq!(
        (of(0, "protocolVersion"), of(0, "onlyProtocolVersion")),
        (json!(1), Value::Null)
    );
    assert_eq!(
        (of(1, "protocolVersion"), of(1, "onlyProtocolVersion")),
        (Value::Null, json!(2))
    );
    assert_eq!(
        (of(0, "problem"), of(1, "problem")),
        (Value::Null, json!(why))
    );
    let (offered, out) = offers(&["chat"], b"first\n/other second\nyes\n", "");
    assert_eq!(offered, [vec![1], vec![2]]);
    let said = format!("(Other could not be started: {why}; still Fake)").to_lowercase();
    let shown = (stdout(&out) + &stderr(&out)).to_lowercase();
    assert!(shown.contains(&said), "{shown}");
    let (_, out) = offers(&["chat", "--agent", "other"], b"first\n", "");
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains(why), "{}", stderr(&out));

    let out = set("other", "auto");
    let auto = "✓ other uses the version of ACP it and Telmoni agree on\n";
    assert_eq!(stdout(&out), auto, "{}", stderr(&out));
    assert_eq!(settings(), before);
    assert_eq!(offers(&listing, b"", "1").0, [vec![2], vec![2]]);

    // Only for one of the person's agents, and as long as it is one.
    assert!(set("other", "v1").status.success());
    assert!(
        sandbox
            .run(&["agent", "remove", "other"], &[])
            .status
            .success()
    );
    assert_eq!(settings()["agent_protocols"], Value::Null);
    let out = set("other", "v2");
    assert_eq!(out.status.code(), Some(1));
    let none = "`other` is not one of your agents: telmoni agent list shows them";
    assert!(stderr(&out).contains(none), "{}", stderr(&out));
    assert_eq!(settings()["agent_protocols"], Value::Null);
    assert_eq!(set("opencode", "v3").status.code(), Some(2));
}

// `agent list` asks each agent what it can do, in the configuration
// directory and not the working one: its sign-in, with the step that fixes
// a signed-out one, and its models and modes; `--json` says the same for a
// script. The account an agent names is shown nowhere.
#[test]
fn agent_list_says_what_each_agent_can_do() {
    use support::{asked_with_methods, offering};
    let sandbox = Sandbox::new();
    let models = offering("sol", &[("sol", "Sol"), ("astra", "Astra")]);
    let mut steps = vec![support::shell("pwd > \"$HOME/asked-in\"")];
    steps.extend(asked_with_methods(
        "unauthenticated",
        models,
        serde_json::json!([
            {"id":"account", "name":"Sign in", "description":"codex login"}
        ]),
    ));
    let bin = sandbox.root.join("bin");
    support::plant_agent(&bin.join("codex-acp"), &steps);
    let path = bin.to_str().unwrap();
    assert!(
        sandbox
            .run(&["agent", "add", "codex-acp"], &[("PATH", path)])
            .status
            .success()
    );

    let list = sandbox.run(&["agent", "list"], &[("PATH", path)]);
    assert!(list.status.success(), "{}", stderr(&list));
    let said = stdout(&list);
    assert!(
        said.starts_with("Your agents\n  codex-acp  Codex  1.0  not signed in  PATH  "),
        "{said}"
    );
    assert!(
        said.ends_with(
            "      sign in with the agent's own program; it says: codex login\n\
             \x20     models: *Sol, Astra\n\
             \x20     modes: *Ask first, Auto\n"
        ),
        "{said}"
    );
    assert!(!said.contains("example.com"), "{said}");
    let asked_in = std::fs::read_to_string(sandbox.home().join("asked-in")).unwrap();
    assert_eq!(
        std::path::Path::new(asked_in.trim()),
        sandbox.telmoni_dir().as_path()
    );

    let json = sandbox.run(&["agent", "list", "--json"], &[("PATH", path)]);
    assert!(!stdout(&json).contains("example.com"));
    let json: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    let agent = &json["agents"][0];
    assert_eq!(agent["id"], "codex-acp");
    assert_eq!(agent["signIn"], "signedOut");
    assert_eq!(agent["signInWith"], "codex login");
    assert_eq!(agent["model"], "sol");
    assert_eq!(
        agent["models"][1],
        serde_json::json!({ "id": "astra", "name": "Astra" })
    );
    assert_eq!(agent["modes"][0]["id"], "ask");

    // The same ID with no advertised method gets no invented login command.
    support::plant_agent(
        &bin.join("codex-acp"),
        &support::asked("unauthenticated", serde_json::Value::Null),
    );
    let generic = sandbox.run(&["agent", "list"], &[("PATH", path)]);
    assert!(stdout(&generic).contains("      sign in with the agent's own program\n"));
    let generic = sandbox.run(&["agent", "list", "--json"], &[("PATH", path)]);
    let generic: serde_json::Value = serde_json::from_slice(&generic.stdout).unwrap();
    assert_eq!(generic["agents"][0]["signIn"], "signedOut");
    assert_eq!(generic["agents"][0]["signInWith"], serde_json::Value::Null);
    assert_eq!(
        generic["agents"][0]["modelsProblem"],
        "the agent listed no models before a chat (session/options)"
    );
    assert!(generic["agents"][0]["modesProblem"].is_null());
    assert_eq!(generic["agents"][0]["mode"], "ask");

    // One that does not say whether it is signed in says how to be.
    support::plant_agent(
        &bin.join("codex-acp"),
        &asked_with_methods(
            "unknown",
            serde_json::Value::Null,
            serde_json::json!([{"id":"login", "name":"Log in", "description":"Run `fake login`"}]),
        ),
    );
    let unsure = stdout(&sandbox.run(&["agent", "list"], &[("PATH", path)]));
    assert!(unsure.contains("  sign-in unknown  "), "{unsure}");
    assert!(
        unsure.contains(
            "      if you are signed out, sign in with the agent's own program; it says: Run \
             `fake login`\n      models: "
        ),
        "{unsure}"
    );
    let unsure = sandbox.run(&["agent", "list", "--json"], &[("PATH", path)]);
    let unsure: serde_json::Value = serde_json::from_slice(&unsure.stdout).unwrap();
    assert_eq!(unsure["agents"][0]["signIn"], "unknown");
    assert_eq!(unsure["agents"][0]["signInWith"], "Run `fake login`");

    // Why one cannot be asked can name its program, whose name is a file's.
    let odd = sandbox.root.join("odd\u{1b}[2J");
    std::fs::copy(bin.join("codex-acp"), &odd).unwrap();
    let odd = odd.to_str().unwrap();
    let added = sandbox.run(&["agent", "add", "odd", "--command", odd], &[]);
    assert!(added.status.success(), "{}", stderr(&added));
    std::fs::write(odd, "#!/nowhere/sh\n").unwrap();
    let list = stdout(&sandbox.run(&["agent", "list", "--json"], &[]));
    let list: serde_json::Value = serde_json::from_str(&list).unwrap();
    let why = list["agents"][1]["problem"].as_str().unwrap();
    assert!(
        why.starts_with("starting /") && why.contains("/odd[2J: "),
        "{why:?}"
    );

    // With none added, JSON is still an object, never prose.
    let empty = Sandbox::new().run(&["agent", "list", "--json"], &[]);
    assert_eq!(stdout(&empty).trim(), "{\n  \"agents\": []\n}");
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

// What the person's Git is told in the environment, as a container does, it
// is told here too: a file ignored that way is copied no more than another.
#[test]
fn what_git_is_told_in_the_environment_counts_here_too() {
    use support::{Step, done, expect, opening, shell};
    let sandbox = Sandbox::new();
    sandbox.checkout();
    let ignored = sandbox.home().join("ignored");
    std::fs::write(&ignored, "*.mine\n").unwrap();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"go""#),
        shell("echo mine >notes.mine; echo two >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let told = [
        ("PATH", path.as_str()),
        ("GIT_CONFIG_COUNT", "2"),
        ("GIT_CONFIG_KEY_0", "core.quotePath"),
        ("GIT_CONFIG_VALUE_0", "false"),
        ("GIT_CONFIG_KEY_1", "core.excludesFile"),
        ("GIT_CONFIG_VALUE_1", ignored.to_str().unwrap()),
    ];
    let held = typed_to(sandbox.command(&["chat"], &told), b"go\n/changes\n");
    assert!(held.status.success(), "{}", stderr(&held));
    let drawn = stdout(&held);
    assert!(drawn.contains("  added    a.txt  +1\n"), "{drawn}");
    assert!(!drawn.contains("notes.mine"), "{drawn}");
}

// A chat held in a Git checkout keeps snapshots of its files beside its
// record, its owner's alone: a turn's changes are shown from them, less what
// the person's own Git settings ignore, the chat reopened can still put them
// back, and forgetting it deletes them too.
#[test]
fn a_chat_in_a_checkout_keeps_its_snapshots_until_it_is_forgotten() {
    use std::os::unix::fs::PermissionsExt;
    use support::{Step, done, edit, expect, opening, shell};
    let sandbox = Sandbox::new();
    sandbox.checkout();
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
        edit("a.txt", Some("one\n"), "two\n"),
        shell("printf 'mine\\n' >notes.mine"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let first = typed(&sandbox, &["chat"], &path, b"edit\n/changes\n");
    assert!(first.status.success(), "{}", stderr(&first));
    assert_eq!(
        stdout(&first),
        format!(
            "Fake 1.0\n\
             · Edit a.txt\n± {}\n  - one\n  + two\n\
             Fake's turn (\"edit\") changed 1 file:\n\
             \x20 changed  a.txt  +1 -1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n",
            file.display()
        )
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
            "(the agent has not seen these: they go with your next message, shown first)\n\
             (The developer undid Fake's turn (\"edit\") in the files, putting 1 file back as \
             before it: a.txt)\n"
        ),
        "{drawn}"
    );
    // The question, and every file it is about, is no part of the chat.
    assert_eq!(
        stderr(&reopened),
        "To put back what Fake's turn (\"edit\") changed:\n\
         \x20 a.txt  goes back to how it was\n\
         ? Put this file back? yes does; no leaves every file as it is\n\
         (/redo takes that back; each agent is told when it is next sent a message)\n"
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
    read_until(child.stdout.as_ref().unwrap(), "Fake 1.0\n");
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
    let ended = ended_within(&mut child, PATIENCE);
    assert_eq!(ended.and_then(|status| status.code()), Some(0));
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

/// Reopening twice after a crash sends nothing until the saved prompt is reviewed and approved.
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
    read_until(child.stdout.as_ref().unwrap(), "recipient has the prompt\n");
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
            stderr(&resumed).contains("delivery unknown"),
            "{}",
            stderr(&resumed)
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
        stderr(&retry).contains("Saved message:\n  | again\n? Send this to Fake?"),
        "{}",
        stderr(&retry)
    );
    let settled = typed(&sandbox, &["resume", chat], &path, b"/retry\n");
    assert!(settled.status.success(), "{}", stderr(&settled));
    assert!(
        stderr(&settled).contains("no interrupted handoff to retry"),
        "{}",
        stderr(&settled)
    );
    assert_eq!(
        std::fs::read_to_string(&received).unwrap(),
        "received\nreceived\n"
    );
}

/// The journal chooses who reopens the chat without replaying a prompt at any boundary.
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
            "message":"review","context":"saved context"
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
        "message":"review"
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
        stderr(&refused).contains("saved recipient `opencode` is unavailable"),
        "{}",
        stderr(&refused)
    );
    assert!(!sandbox.work().join("unexpected-start").exists());
    assert!(!sandbox.work().join("unexpected").exists());
}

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
    let opened = typed(&sandbox, &["chat", "--agent", "second"], &path, b"");
    assert!(opened.status.success(), "{}", stderr(&opened));
    let listed = stdout(&sandbox.run(&["resume"], &[]));
    let id = listed
        .lines()
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let reopened = typed(&sandbox, &["resume", id], &path, b"");
    assert!(reopened.status.success(), "{}", stderr(&reopened));
    assert!(
        stdout(&reopened).starts_with("Second 1.0\n"),
        "{}",
        stdout(&reopened)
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
/// messages kept from an agent, a reviewer, an undo, sessions opened again, and
/// a hand-over that was changed by hand and that its agent stopped over. ⚠ The
/// program of that day wrote this one too: nobody changes it.
const KEPT_WHOLE: &str = include_str!("records/2026-12-31.jsonl");

// All that an earlier version kept of a chat still counts there: what stands,
// what is kept from whom, who reviews, the session of each agent, and the
// hand-over that came to nothing.
#[test]
fn what_an_earlier_version_kept_of_a_chat_still_counts() {
    use support::prompts;
    let sandbox = Sandbox::new();
    let record = plant_chat(&sandbox, "1798698333-1", KEPT_WHOLE);
    let before = std::fs::read_to_string(&record).unwrap();
    let kept = |name: &str| sandbox.root.join(format!("to-{name}"));
    let path = added_agent(&sandbox, &hello_agent());
    for (id, title) in [("one", "One"), ("two", "Two"), ("three", "Checker")] {
        let again = Speaks::V1.script(&kept(id), title, true, &[(":", None, "Heard.\n")]);
        another_agent(&sandbox, &path, id, &again);
    }
    let resumed = |typed_there: &str| {
        let args = ["resume", "1798698333-1", "--agent", "one"];
        let out = typed(&sandbox, &args, &path, typed_there.as_bytes());
        assert!(out.status.success(), "{}", stderr(&out));
        (stdout(&out), stderr(&out))
    };

    let found = stdout(&sandbox.run(&["search", "SOURCE UNKNOWN"], &[]));
    assert!(
        found.contains("    #20 told: Files changed during review, source unknown: added c.txt\n"),
        "{found}"
    );
    let (drawn, beside) =
        resumed("/note\n/handoff\n/retry\nno\n@three look again\n@one go on\nyes\n");
    for said in [
        "Constraints\n  4. keep the old command as it is (#2)\n",
        "  6. the columns are id, name and created_at (#6)\nPinned\n  7. #1, whole: plan an export\n",
        "To do\n  9. write the help text (#14, 1 file changed)\nDone\n  8. the export writes",
        " [note 5 took its place]\n  3. the columns are id, name and created (#2) [note 6 took its \
         place]\n",
        "  | Another line that the developer added.\nSaved message:\n  | write the help text\n",
        "(retry cancelled; still One)\n",
    ] {
        assert!(drawn.contains(said), "{said}\n{drawn}");
    }
    for said in [
        "(this is written anew, without what you changed in it before: /handoff shows that)\n",
        "(nothing was sent; no provider review mode configured for Checker.",
    ] {
        assert!(beside.contains(said), "{said}\n{beside}");
    }
    // One goes on in the session it had, told what came after its last answer.
    let all = support::kept(&kept("one"));
    assert_eq!(all[1]["params"]["sessionId"], "s1", "{all:?}");
    let sent = prompts(&kept("one"));
    let [[told, message]] = &sent.iter().map(|sent| &sent[..]).collect::<Vec<_>>()[..] else {
        panic!("{sent:?}");
    };
    assert_eq!(message, "go on");
    assert!(
        told.contains(
            "\n\nWhat happened since you last spoke, in order:\n- #23 The developer, to Two: write \
             the help text\n- #24 Two said nothing (its turn ended: error: the agent stopped)\n\n"
        ),
        "{told}"
    );
    for name in ["two", "three"] {
        assert_eq!(prompts(&kept(name)), Vec::<Vec<String>>::new(), "{name}");
    }

    // What is kept from the one who reviews stays so, with what came of it.
    configure_review(&sandbox, "three", "locked");
    let (_, beside) = resumed("@three look again\nyes\n");
    let sent = prompts(&kept("three"));
    assert_eq!(sent.len(), 1, "{beside}");
    assert_eq!(sent[0].last().unwrap(), "look again");
    let copy = sandbox.telmoni_dir().join("shared/three/1798698333-1.md");
    let copy = std::fs::read_to_string(copy).unwrap();
    for (all, known) in [
        (&sent[0][0], "order:\n- #20 Files changed during review"),
        (&copy, "Then it is created_at."),
    ] {
        assert!(all.contains(known), "{known}\n{all}");
        for private in ["The columns, in order", "which time zone", "keep the old"] {
            assert!(!all.contains(private), "{private}\n{all}");
        }
    }
    let after = std::fs::read_to_string(&record).unwrap();
    assert!(after.starts_with(&before) && after.len() > before.len());
}

// What the chat is for, what binds it, what was agreed and what was ruled out,
// each with why, outlast the program: once the chat is opened again, two agents
// that were never in it are told what stands now, and what it took the place of.
#[test]
fn what_stands_and_why_reaches_other_agents_once_the_chat_is_opened_again() {
    use support::{opening_as, prompts};
    let sandbox = Sandbox::new();
    let kept = |name: &str| sandbox.root.join(format!("to-{name}"));
    let plan = "Constraint: add no crates\nReason: the build is slow\n\
                Decision: put commas between columns\nReason: the importer needs them\n\
                Rejected: a stream\nReason: the table is small";
    let path = added_agent(&sandbox, &hello_agent());
    for (id, title, says) in [
        ("one", "One", plan),
        ("two", "Two", "Heard."),
        ("three", "Three", "Heard."),
    ] {
        let steps = answering(
            &kept(id),
            opening_as(title, serde_json::Value::Null),
            &[says],
        );
        another_agent(&sandbox, &path, id, &steps);
    }
    let first = typed(
        &sandbox,
        &["chat", "--agent", "one"],
        &path,
        b"/note objective: an export, as support asks for one\n\
          plan it\n\
          /note objective: a CSV export, as support opens it in a sheet\n\
          /note 3: put semicolons between columns, as names hold commas\n\
          /note 2 keep\n",
    );
    assert!(first.status.success(), "{}", stderr(&first));

    let listed = stdout(&sandbox.run(&["resume"], &[]));
    let id = listed.lines().nth(1).unwrap();
    let id = id.split_whitespace().next().unwrap();
    let reopened = typed(
        &sandbox,
        &["resume", id, "--agent", "two"],
        &path,
        b"/note\nwrite it\nyes\n@three check it\nyes\n",
    );
    assert!(reopened.status.success(), "{}", stderr(&reopened));
    let shown = stdout(&reopened);
    for said in [
        "Objective\n  5. a CSV export, as support opens it in a sheet",
        "Constraints\n  2. add no crates (reason: the build is slow)",
        "Decisions\n  6. put semicolons between columns, as names hold commas",
        "Rejected\n  4. a stream (reason: the table is small)",
    ] {
        assert!(shown.contains(said), "{said}\n{shown}");
    }
    for name in ["two", "three"] {
        let sent = prompts(&kept(name));
        assert_eq!(sent.len(), 1, "{name}: {}", stderr(&reopened));
        let told = &sent[0][0];
        let (_, stands) = told
            .split_once("until the developer confirms it.\n")
            .unwrap();
        let (stands, _) = stands.split_once("\nWhat has happened").unwrap();
        assert_eq!(
            stands,
            "Objective:\n- 5 (#3): a CSV export, as support opens it in a sheet\n\
             \x20 It took the place of 1 (#1): an export, as support asks for one\n\
             Constraints:\n- 2 (#3): add no crates (reason: the build is slow)\n\
             Decisions:\n- 6 (#3): put semicolons between columns, as names hold commas\n\
             \x20 It took the place of 3, said by One (#3): put commas between columns \
             (reason: the importer needs them)\n\
             Rejected:\n- 4, said by One (#3): a stream (reason: the table is small)\n",
            "{name}: {told}"
        );
    }
}

// Pins, a pin that was taken off and a correction that was corrected in turn
// outlast the program: once the chat is opened again, an agent new to it is
// told what stands now under every message that decided otherwise, and saying
// the first decision again brings nothing back.
#[test]
fn pins_and_corrections_hold_once_the_chat_is_opened_again() {
    use support::{opening_as, prompts};
    let sandbox = Sandbox::new();
    let kept = |name: &str| sandbox.root.join(format!("to-{name}"));
    let path = added_agent(&sandbox, &hello_agent());
    for (id, title, says) in [
        ("one", "One", "Got it."),
        ("two", "Two", "Decision: use tabs"),
    ] {
        let steps = answering(
            &kept(id),
            opening_as(title, serde_json::Value::Null),
            &[says],
        );
        another_agent(&sandbox, &path, id, &steps);
    }
    let first = typed(
        &sandbox,
        &["chat", "--agent", "one"],
        &path,
        b"Decision: use tabs\n\
          /pin 1\n\
          /pin never push to main\n\
          /pin keep the public API stable\n\
          /note 1: use spaces\n\
          /note 5: use four spaces\n\
          /unpin 4\n",
    );
    assert!(first.status.success(), "{}", stderr(&first));

    let listed = stdout(&sandbox.run(&["resume"], &[]));
    let id = listed.lines().nth(1).unwrap();
    let id = id.split_whitespace().next().unwrap();
    let reopened = typed(
        &sandbox,
        &["resume", id, "--agent", "two"],
        &path,
        b"/note\n/thread 1\n/unpin 2\n/note 1: use tabs after all\nwrite it\nyes\n/note\n",
    );
    assert!(reopened.status.success(), "{}", stderr(&reopened));
    let (shown, beside) = (stdout(&reopened), stderr(&reopened));
    // Listed twice, the same: what Two said again was not kept.
    let stands = "Decisions\n  6. use four spaces (#2)\nPinned\n  2. #1, whole: Decision: use tabs \
                  (its decision 1 no longer stands)\n  3. never push to main (#2)\nNo longer \
                  standing\n  1. use tabs (#1) [note 5 took its place]\n  5. use spaces (#2) [note \
                  6 took its place]\n  4. keep the public API stable (#2) [taken off]\n";
    assert_eq!(shown.matches(stands).count(), 2, "{shown}");
    let marked = "(⚠ Its decision 1 no longer stands: 6 took its place.)\n";
    for said in [
        marked,
        "(note 2 is the pin of #1: /unpin 1 takes that off; nothing was changed)\n",
        "(note 5 took the place of note 1, and note 6 stands there now: /note lists them; nothing \
         was changed)\n",
        "(⚠ this says note 1 again, which no longer stands: that stays so; /note lists them)\n",
    ] {
        assert!(beside.contains(said), "{said}\n{beside}");
    }

    let sent = prompts(&kept("two"));
    assert_eq!(sent.len(), 1, "{beside}");
    let told = &sent[0][0];
    let (_, stands) = told
        .split_once("until the developer confirms it.\n")
        .unwrap();
    let (stands, after) = stands.split_once("\nWhat has happened").unwrap();
    assert_eq!(
        stands,
        "Decisions:\n- 6 (#2): use four spaces\n\
         \x20 It took the place of 5 (#2): use spaces\n\
         \x20 It took the place of 1 (#1): use tabs\n\
         Pinned:\n- 2: #1, by the developer, whole:\n> Decision: use tabs\n\
         \x20 (⚠ Its decision 1 no longer stands: 6 took its place.)\n\
         - 3 (#2): never push to main\n\
         No longer standing, whatever is said of it below:\n\
         - 4 (#2): keep the public API stable\n\n\
         The task, as the developer first put it:\nDecision: use tabs\n\
         \x20 (⚠ Its decision 1 no longer stands: 6 took its place.)\n",
        "{told}"
    );
    for said in [
        "- #1 The developer, to One: Decision: use tabs\n  (⚠ Its decision 1 no longer stands: 6 \
         took its place.)\n",
        "): use spaces\n  (⚠ Its decision 5 no longer stands: 6 took its place.)\n",
    ] {
        assert!(after.contains(said), "{said}\n{told}");
    }
    assert!(!told.contains("5 took its place"), "{told}");
}

#[test]
fn reopening_a_chat_keeps_work_linked_to_its_plan_and_its_completion() {
    use support::{opening_as, prompts};
    let sandbox = Sandbox::new();
    let kept = |name: &str| sandbox.root.join(format!("to-{name}"));
    let path = added_agent(&sandbox, &hello_agent());
    let plan = "- [x] read the schema\n- [ ] add an export\n\
                Open questions:\n- Which encoding?\n- Which delimiter?\n\
                Remaining tasks:\n- document the export";
    let report = "Answered 3: UTF-8\n- [x] add an export";
    for (id, name, answers) in [
        ("one", "One", vec![plan, report]),
        ("two", "Two", vec!["Heard."]),
    ] {
        let steps = answering(
            &kept(id),
            opening_as(name, serde_json::Value::Null),
            &answers,
        );
        another_agent(&sandbox, &path, id, &steps);
    }
    let first = typed(
        &sandbox,
        &["chat", "--agent", "one"],
        &path,
        b"plan it\n/note 3 keep\nimplement it\n/note\n/note 3 answered\n",
    );
    assert!(first.status.success(), "{}", stderr(&first));
    assert!(
        stdout(&first).contains("Which encoding? (#2) (answered, says One in #5)"),
        "{}",
        stdout(&first)
    );

    let listed = stdout(&sandbox.run(&["resume"], &[]));
    let id = listed
        .lines()
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let reopened = typed(
        &sandbox,
        &["resume", id, "--agent", "two"],
        &path,
        b"/note all\n/thread 5\ncheck what remains\nyes\n",
    );
    assert!(reopened.status.success(), "{}", stderr(&reopened));
    let shown = stdout(&reopened);
    for line in [
        "Open questions\n  4. Which delimiter? (#2)",
        "To do\n  5. document the export (#2)",
        "Done\n  1. read the schema (#2)",
        "3. Which encoding? (#2) [answered by #5]",
        "#5, One:\n  | Answered 3: UTF-8",
    ] {
        assert!(shown.contains(line), "{line}\n{shown}");
    }
    let sent = prompts(&kept("two"));
    let copy = sandbox.telmoni_dir().join(format!("shared/two/{id}.md"));
    for text in [&sent[0][0], &std::fs::read_to_string(copy).unwrap()] {
        for item in [
            "Open questions:\n- 4, said by One (#2): Which delimiter?",
            "To do:\n- 5, said by One (#2): document the export",
            "Done:\n- 1, said by One (#2): read the schema",
            "2, said by One (#2): add an export [done by #5]",
            "3 (#2): Which encoding? [answered by #5]",
        ] {
            assert_eq!(text.matches(item).count(), 1, "{item}\n{text}");
        }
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

// What was said is found in every chat, whatever folder that is of, newest
// first: each message that holds all the words, by the number it has there.
#[test]
fn what_was_said_is_found_in_every_chat() {
    let sandbox = Sandbox::new();
    let row = |by: &str, text: &str| {
        let mut row = serde_json::json!({ "by": by, "text": text });
        match by {
            "developer" => row["to"] = "opencode".into(),
            _ => row["signed"] = "Fake".into(),
        }
        format!("{row}\n")
    };
    let chat = |name: &str, folder: &str, started: u64, rows: &[String]| {
        let opening = serde_json::json!({ "chat": 1, "cwd": folder, "started": started });
        let agent = r#"{"agent":"opencode","name":"Fake"}"#;
        plant_chat(
            &sandbox,
            name,
            &format!("{opening}\n{agent}\n{}", rows.concat()),
        )
    };
    let many: Vec<String> = (1..=7)
        .map(|n| row("opencode", &format!("export {n}")))
        .collect();
    chat("1-1", "/elsewhere/a", 1, &many);
    let two = [
        row("developer", "Plan the Export,\nwith\tcolumn names"),
        row("opencode", "the export has a column"),
        row("opencode", "nothing"),
    ];
    chat("2-2", "/elsewhere/b", 2, &two);
    let search = |words: &[&str]| {
        let args: Vec<&str> = ["search"].iter().chain(words).copied().collect();
        let out = sandbox.run(&args, &[]);
        (out.status.code(), stdout(&out), stderr(&out))
    };
    let (code, found, _) = search(&["export"]);
    assert_eq!(code, Some(0));
    let lines: Vec<&str> = found.lines().collect();
    assert_eq!(lines[0], "2 chats say that, newest first");
    let of = |id: &str, folder: &str| {
        let whole = |line: &&str| line.starts_with(&format!("  {id}  ")) && line.ends_with(folder);
        lines.iter().position(whole).unwrap()
    };
    assert!(of("2-2", "  Fake  /elsewhere/b") < of("1-1", "  Fake  /elsewhere/a"));
    assert!(
        found.contains("    #1 you to Fake: Plan the Export, with column names\n    #2 Fake: the"),
        "{found}"
    );
    assert!(
        found.contains("    #5 Fake: export 5\n    and 2 more\n"),
        "{found}"
    );

    // All the words, in one message; and several in one word, as they stand.
    let (_, found, _) = search(&["COLUMN names", "export"]);
    assert!(found.starts_with("1 chat says that\n"), "{found}");
    assert_eq!(found.matches("    #").count(), 1, "{found}");
    let none = "No chat on this computer says that\n";
    assert_eq!(
        search(&["export", "zebra"]),
        (Some(0), none.to_owned(), String::new())
    );
    let (code, _, why) = search(&[" "]);
    assert_eq!(code, Some(1));
    assert!(why.contains("say what to look for"), "{why}");

    // One that is no chat any more is said, and hides no other.
    plant_chat(&sandbox, "3-3", "not a record\n");
    let (code, found, why) = search(&["zebra"]);
    assert_eq!((code, &*found), (Some(0), none));
    assert!(
        why.contains("1 of the chats could not be read, and may say it too"),
        "{why}"
    );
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

// A chat that cannot write to its agent fails: only its own output going unread ends it quietly.
#[test]
fn chat_fails_when_its_agent_takes_no_more() {
    let sandbox = Sandbox::new();
    let mut steps = support::opening();
    let opened = steps.pop().unwrap();
    // It reads no more, and only then says its session is open: it is still
    // there when the message comes.
    let stays = support::shell("/bin/sleep 1");
    steps.extend([support::shell("exec 0<&-"), opened, stays]);
    let path = added_agent(&sandbox, &steps);
    let out = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    stopped_and_kept(&stderr(&out));
}

// A chat whose lock cannot be taken names the file and why, and starts no agent.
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
        said.starts_with("telmoni: the chat's lock /")
            && said.contains("/chats/")
            && said.contains(".lock could not be taken: "),
        "{said}"
    );
}

/// `telmoni chat` where no file may pass one block: a write beyond that
/// fails, the signal it brings ignored.
#[cfg(target_os = "linux")]
fn chat_with_a_full_disk(sandbox: &Sandbox, path: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "trap '' XFSZ; ulimit -f 1; exec \"$0\" chat"])
        .arg(env!("CARGO_BIN_EXE_telmoni"))
        .current_dir(sandbox.work())
        .env_clear()
        .env("HOME", sandbox.home())
        .env("PATH", path);
    command
}

// A record that stops taking writes is said once, and the chat goes on unrecorded.
#[cfg(target_os = "linux")]
#[test]
fn a_chat_whose_record_stops_taking_writes_says_so_once() {
    use support::{Step, chunk, done, expect, opening};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    for turn in 0..12 {
        steps.extend([
            expect(r#""text":"hello""#),
            chunk("hi there"),
            done(3 + turn, "end_turn"),
        ]);
    }
    steps.push(Step::UntilInputCloses);
    let path = added_agent(&sandbox, &steps);
    let lines = b"hello\n".repeat(12);
    let out = typed_to(chat_with_a_full_disk(&sandbox, &path), &lines);
    assert!(out.status.success(), "{}", stderr(&out));
    let said = stdout(&out);
    let told = said.matches("(this chat is no longer recorded: ").count();
    assert_eq!(told, 1, "{said}");
    assert_eq!(said.matches("hi there").count(), 12, "{said}");
}

// ⚠ A message goes to another agent only where a chat cut short would know
// it had: one that cannot be recorded is not sent, which is said, and the
// agent the chat is with works on.
#[cfg(target_os = "linux")]
#[test]
fn a_handoff_that_cannot_be_recorded_is_not_sent() {
    use support::{Step, chunk, done, expect, opening, opening_as, shell};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"plan it""#),
        chunk("a plan"),
        done(3, "end_turn"),
        expect(r#""text":"go on""#),
        chunk("carried on"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut steps = opening_as("Other", serde_json::Value::Null);
    steps.push(shell("IFS= read -r line && printf '%s' \"$line\" >sent"));
    another_agent(&sandbox, &path, "other", &steps);
    // Longer than all the record can still take.
    let input = format!(
        "plan it\n/other {}\nyes\n/opencode go on\n",
        "review ".repeat(400)
    );
    let out = typed_to(chat_with_a_full_disk(&sandbox, &path), input.as_bytes());
    assert!(out.status.success(), "{}", stderr(&out));
    let said = stderr(&out);
    assert!(
        said.contains(
            "(the handoff could not be saved; nothing was sent. The current chat can continue)"
        ) && !said.contains("? Send it"),
        "{said}"
    );
    // The yes was for the question that was not asked.
    assert!(
        said.contains("(not sent: \"yes\". It was for Other, and Fake works here;"),
        "{said}"
    );
    assert!(stdout(&out).ends_with("\ncarried on\n"), "{}", stdout(&out));
    assert!(!sandbox.work().join("sent").exists());
}

// An agent whose own program goes by another name than the registry gives it
// is found on `PATH` by that too, started as it is when it speaks the
// protocol.
#[test]
fn a_scan_finds_an_agents_own_program_on_the_path() {
    let sandbox = Sandbox::new();
    let bin = sandbox.root.join("bin");
    plant_executable(&bin.join("agy"));
    plant_executable(&bin.join("gemini"));
    let found = stdout(&sandbox.run(&["agent", "scan"], &[("PATH", bin.to_str().unwrap())]));
    for (row, runs) in [
        (
            "  antigravity-acp  Antigravity    -  PATH  ",
            "/bin/agy acp\n",
        ),
        (
            "  gemini           Gemini CLI     -  PATH  ",
            "/bin/gemini --acp\n",
        ),
    ] {
        assert!(found.contains(row) && found.contains(runs), "{found}");
    }
}

// The settings name programs to start, so they are never read from a path
// that a checkout the program is run in could fill.
#[test]
fn agents_are_not_read_from_a_folder_named_relative_to_this_one() {
    let sandbox = Sandbox::new();
    let planted = sandbox.work().join("settings");
    std::fs::create_dir(&planted).unwrap();
    std::fs::write(planted.join("config.json"), r#"{"agents":["planted"]}"#).unwrap();
    for args in [
        &["agent", "list"][..],
        &["chat"],
        &["resume"],
        &["forget", "1-1"],
    ] {
        let refused = sandbox.run(args, &[("TELMONI_CONFIG_DIR", "settings")]);
        assert_eq!(refused.status.code(), Some(1), "{args:?}");
        assert_eq!(stdout(&refused), "", "{args:?}");
        assert!(
            stderr(&refused).contains("need an absolute path in TELMONI_CONFIG_DIR"),
            "{}",
            stderr(&refused)
        );
    }
}

#[test]
fn a_registry_install_works_offline_for_listing_chat_and_readding() {
    let sandbox = Sandbox::new();
    let home = sandbox.telmoni_dir().join("agents/example-acp");
    let command = home.join("package/bin/runner");
    // Only one that chats is told to open no browser: one that is asked what
    // it can do would leave out the ways to sign in that take one.
    let plant = |no_browser: &str, steps: Vec<support::Step>| {
        let mut script = vec![support::shell(&format!(
            r#"[ "$1" = "two words" ] && [ "$EXAMPLE_MODE" = stdio ] && [ "$NO_BROWSER" = "{no_browser}" ] || exit 8"#,
        ))];
        script.extend(steps);
        support::plant_agent(&command, &script);
    };
    plant("", support::asked("not_required", serde_json::Value::Null));
    let installed = serde_json::json!({
        "name": "Example", "version": "1.2.3", "command": "package/bin/runner",
        "args": ["two words"], "env": {"EXAMPLE_MODE": "stdio"}
    });
    std::fs::write(home.join("agent.json"), installed.to_string()).unwrap();
    let added = sandbox.run(&["agent", "install", "example-acp"], &[]);
    assert!(added.status.success(), "{}", stderr(&added));
    let list = sandbox.run(&["agent", "list", "--json"], &[]);
    let json: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    let found = &json["agents"][0];
    assert_eq!(found["source"], "ACP Registry");
    assert_eq!(found["command"], command.to_str().unwrap());
    assert_eq!(found["signIn"], "notNeeded");
    assert_eq!(found["args"], serde_json::json!(["two words"]));
    assert_eq!(found["env"], installed["env"]);
    plant("1", hello_agent());
    let response = typed(&sandbox, &["chat"], "", b"hello\n");
    assert_eq!(stdout(&response), "Fake 1.0\nhi there\n");
    assert!(response.status.success(), "{}", stderr(&response));

    assert!(
        sandbox
            .run(&["agent", "remove", "example-acp"], &[])
            .status
            .success()
    );
    assert!(command.is_file());
    assert!(
        sandbox
            .run(&["agent", "add", "example-acp"], &[])
            .status
            .success()
    );
    let scan = stdout(&sandbox.run(&["agent", "scan"], &[]));
    let row = scan.lines().nth(1).unwrap();
    // All it is started with, and as a shell takes it: a person is told to
    // run that line to see why an agent stopped.
    let line = format!("EXAMPLE_MODE=stdio {} 'two words'", command.display());
    assert_eq!(
        row,
        format!("  example-acp  Example  1.2.3  added  ACP Registry  {line}")
    );
    support::plant_agent(&command, &[support::shell("exit 3")]);
    let stopped = typed(&sandbox, &["chat"], "", b"hello\n");
    assert_eq!(
        stderr(&stopped),
        format!(
            "telmoni: the agent stopped before it began: to see why, run it yourself: {line}\n"
        )
    );
}

#[test]
fn discovery_is_passive_and_sign_in_guidance_comes_from_the_agent() {
    use serde_json::json;
    let sandbox = Sandbox::new();
    let bin = sandbox.root.join("bin");
    let path = bin.to_str().unwrap();
    let cache = sandbox.telmoni_dir().join("agents");
    std::fs::create_dir_all(&cache).unwrap();
    // Read, it would be an error.
    std::fs::write(sandbox.telmoni_dir().join("credentials.json"), "{").unwrap();
    std::fs::write(cache.join(format!("path-{}.json", telmoni::agents::platform())), json!([
        {"id":"future-acp","name":"Future","command":"runner","args":["two words"],"env":{"EXAMPLE_MODE":"stdio"}}
    ]).to_string()).unwrap();

    let plant = |steps: Vec<support::Step>| {
        let mut script = vec![support::shell(
            r#"echo started >> "$HOME/runs"
[ "$#" = 1 ] && [ "$1" = "two words" ] && [ "$EXAMPLE_MODE" = stdio ] || exit 5"#,
        )];
        script.extend(steps);
        support::plant_agent(&bin.join("runner"), &script);
    };
    plant(support::asked_with_methods(
        "unauthenticated",
        json!([]),
        json!([
            {"type":"terminal","id":"unsupported","name":"Do not use","args":["ignored"]},
            {"type":"agent","id":"opaque","name":"Sign in","description":"Open\nFuture\u{1b} settings"}
        ]),
    ));
    let run = |args: &[&str]| sandbox.run(args, &[("PATH", path)]);
    let scan = run(&["agent", "scan"]);
    assert!(stdout(&scan).contains("future-acp  Future    -  PATH"));
    assert!(run(&["agent", "add", "future-acp"]).status.success());
    assert!(!sandbox.home().join("runs").exists());

    let list = run(&["agent", "list", "--json"]);
    let listed: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(listed["agents"][0]["signInWith"], "Open Future settings");
    assert!(!stdout(&list).contains("example.com"));
    let human = stdout(&run(&["agent", "list"]));
    assert!(human.contains("sign in with the agent's own program; it says: Open Future settings"));
    assert!(!human.contains("opaque"));

    let active = bin.join("active");
    let mut ready = support::opening();
    ready.push(support::Step::UntilInputCloses);
    support::plant_agent(&active, &ready);
    assert!(
        run(&[
            "agent",
            "add",
            "primary",
            "--command",
            active.to_str().unwrap()
        ])
        .status
        .success()
    );
    let models = typed(&sandbox, &["chat", "--agent", "primary"], path, b"/model\n");
    assert!(models.status.success(), "{}", stderr(&models));
    assert!(
        stdout(&models).contains(
            "Sign in to Future to use these, with the agent's own program; it says: Open Future \
             settings"
        ),
        "{}",
        stdout(&models)
    );
    plant(hello_agent());
    let result = typed(
        &sandbox,
        &["chat", "--agent", "future-acp"],
        path,
        b"hello\n",
    );
    assert_eq!(stdout(&result), "Fake 1.0\nhi there\n");
}

#[test]
fn manual_then_installed_then_path_then_editor_win_for_one_id() {
    use serde_json::json;
    let sandbox = Sandbox::new();
    let folder = sandbox.home().join(if cfg!(target_os = "macos") {
        "Library/Application Support"
    } else {
        ".local/share"
    });
    let editor = folder.join("example/external_agents/registry");
    let registry = sandbox.telmoni_dir().join("agents/opencode");
    let manual = sandbox.root.join("manual");
    let installed = registry.join("package/local");
    let first = sandbox.root.join("first/opencode");
    let second = sandbox.root.join("second/opencode");
    let other = editor.join("opencode/v_1.0.0/bin/runner");
    for executable in [&manual, &installed, &first, &second, &other] {
        plant_executable(executable);
    }
    std::fs::write(
        editor.join("registry.json"),
        json!({"agents":[{"id":"opencode","name":"Other",
            "distribution":{"binary":{telmoni::agents::platform():{
                "cmd":"./bin/runner","args":["editor"],"env":{"EXAMPLE_MODE":"editor"}
            }}}
        }]})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        registry.join("agent.json"),
        json!({"name":"Installed","version":"1.0.0","command":"package/local","args":[]})
            .to_string(),
    )
    .unwrap();
    let result = sandbox.run(
        &[
            "agent",
            "add",
            "opencode",
            "--command",
            manual.to_str().unwrap(),
        ],
        &[],
    );
    assert!(result.status.success());
    let path = std::env::join_paths([first.parent().unwrap(), second.parent().unwrap()]).unwrap();
    let path = path.to_str().unwrap();
    for expected in [&manual, &installed, &first, &second, &other] {
        let found = stdout(&sandbox.run(&["agent", "scan"], &[("PATH", path)]));
        assert_eq!(found.matches("  opencode  ").count(), 1, "{found}");
        assert!(found.contains(expected.to_str().unwrap()), "{found}");
        if expected == &other {
            let mut steps = vec![support::shell(
                r#"[ "$1" = editor ] && [ "$EXAMPLE_MODE" = editor ] || exit 1"#,
            )];
            steps.extend(hello_agent());
            support::plant_agent(expected, &steps);
            let out = typed(&sandbox, &["chat"], "", b"hello\n");
            assert_eq!(stdout(&out), "Fake 1.0\nhi there\n");
        }
        std::fs::remove_file(expected).unwrap();
        if expected == &manual {
            // ⚠ The ID is for the program the person named: with that gone it
            // stands for no other, which they did not choose, until they do.
            let found = stdout(&sandbox.run(&["agent", "scan"], &[("PATH", path)]));
            assert!(!found.contains("opencode"), "{found}");
            let out = typed(&sandbox, &["chat"], path, b"hello\n");
            assert_eq!((out.status.code(), stdout(&out).as_str()), (Some(1), ""));
            let gone = "`opencode` is no longer found on this machine";
            assert!(stderr(&out).contains(gone), "{}", stderr(&out));
            let add = || sandbox.run(&["agent", "add", "opencode"], &[("PATH", path)]);
            let how = "which cannot be started: telmoni agent remove opencode first";
            assert!(stderr(&add()).contains(how), "{}", stderr(&add()));
            let removed = sandbox.run(&["agent", "remove", "opencode"], &[]);
            assert!(removed.status.success(), "{}", stderr(&removed));
            assert_eq!(stdout(&add()), "✓ Added opencode (Installed)\n");
        }
    }
}

// Settings a person wrote by hand start nothing the commands would refuse: a
// command that is not a whole path would be the working directory's own, and
// an ID that is none could write to the terminal. Of two commands for one ID
// the first is it.
#[test]
fn settings_written_by_hand_name_agents_as_the_commands_do() {
    let sandbox = Sandbox::new();
    let (here, there) = (sandbox.work().join("planted"), sandbox.root.join("good"));
    support::plant_agent(&here, &[support::shell(": >ran"), support::Step::Exit(0)]);
    support::plant_agent(&there, &hello_agent());
    let there = there.to_str().unwrap();
    let odd = "odd\u{1b}[31m";
    let settings = serde_json::json!({
        "agents": ["here", odd, "good"],
        "agent_commands": [
            { "id": "here", "command": "./planted" },
            { "id": odd, "command": there },
            { "id": "good", "command": there, "args": ["first"] },
            { "id": "good", "command": there, "args": ["second"] },
            { "id": "unlisted", "command": there },
        ],
    });
    std::fs::create_dir_all(sandbox.telmoni_dir()).unwrap();
    let config = sandbox.telmoni_dir().join("config.json");
    std::fs::write(&config, settings.to_string()).unwrap();
    let scanned = stdout(&sandbox.run(&["agent", "scan"], &[]));
    let rows: Vec<&str> = scanned.lines().filter(|l| l.starts_with("  ")).collect();
    assert_eq!(rows.len(), 2, "{scanned}");
    assert!(rows[0].starts_with("  good "), "{scanned}");
    assert!(rows[0].ends_with("/good first"), "{scanned}");
    assert!(rows[1].starts_with("  unlisted "), "{scanned}");
    let out = typed(&sandbox, &["chat", "--agent", "here"], "", b"hello\n");
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(!sandbox.work().join("ran").exists());
    let out = typed(&sandbox, &["chat", "--agent", "good"], "", b"hello\n");
    assert_eq!(stdout(&out), "Fake 1.0\nhi there\n", "{}", stderr(&out));
    // Any of them can be taken out again.
    for id in ["here", odd, "good", "unlisted"] {
        let removed = sandbox.run(&["agent", "remove", id], &[]);
        assert!(removed.status.success(), "{id:?}: {}", stderr(&removed));
    }
    let left = std::fs::read_to_string(&config).unwrap();
    assert_eq!(left, "{}");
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

/// Has a turn change `a.txt` and `ro/b.txt`, each from the first of its texts
/// to the second, and undoes it while nothing can be written in `ro`: that
/// file is left, and nothing was cut short. Returns the chat; none where a
/// folder's mode stops nobody, as it does not stop root.
fn half_undone(sandbox: &Sandbox, a: [&str; 2], b: [&str; 2]) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    use support::{Step, done, edit, expect, opening};
    sandbox.checkout();
    let ro = sandbox.work().join("ro");
    std::fs::create_dir(&ro).unwrap();
    std::fs::write(sandbox.work().join("a.txt"), a[0]).unwrap();
    std::fs::write(ro.join("b.txt"), b[0]).unwrap();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"go""#),
        edit("a.txt", Some(a[0]), a[1]),
        edit("ro/b.txt", Some(b[0]), b[1]),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(sandbox, &steps);
    let made = typed(sandbox, &["chat"], &path, b"go\n");
    assert!(made.status.success(), "{}", stderr(&made));
    let chat = sandbox.held();
    let mut again = opening();
    again.push(Step::UntilInputCloses);
    support::plant_agent(&sandbox.root.join("bin").join("opencode"), &again);
    let lock = |mode| {
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    lock(0o555);
    let stops = std::fs::write(ro.join("probe"), "").is_err();
    let undone = typed(sandbox, &["resume", &chat], &path, b"/undo\nyes\n");
    lock(0o755);
    assert!(undone.status.success(), "{}", stderr(&undone));
    if !stops {
        return None;
    }
    let read = |name: &str| std::fs::read_to_string(sandbox.work().join(name)).unwrap();
    assert_eq!([read("a.txt"), read("ro/b.txt")], [a[0], b[1]]);
    Some(chat)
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

// An empty folder made where a chat's folder was lets the chat be forgotten
// also inside a repository, where the snapshots can then be read and tell
// what was not put back. ⚠ The chat was once kept all the same, against what
// it had just said.
#[test]
fn an_empty_folder_inside_a_repository_lets_its_chat_be_forgotten() {
    use support::{Step, done, edit, expect, opening};
    let sandbox = Sandbox::new();
    sandbox.checkout();
    let sub = sandbox.work().join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("a.txt"), "one\n").unwrap();
    std::fs::write(sub.join("b.txt"), "two\n").unwrap();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"swap""#),
        edit("a.txt", Some("one\n"), "two\n"),
        edit("b.txt", Some("two\n"), "one\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut command = sandbox.command(&["chat"], &[("PATH", &path)]);
    command.current_dir(&sub);
    let made = typed_to(command, b"swap\n");
    assert!(made.status.success(), "{}", stderr(&made));
    let mut kept = std::fs::read_dir(sandbox.telmoni_dir().join("chats")).unwrap();
    let chat = kept.find_map(|file| {
        let name = file.unwrap().file_name();
        name.to_str()?.strip_suffix(".jsonl").map(str::to_owned)
    });
    let chat = chat.unwrap();
    let chats = killed_restoring(&sandbox, &chat, "undo", &["a.txt", "b.txt"]);
    // The first is back, and what it held is not yet in the other.
    std::fs::write(sub.join("a.txt"), "one\n").unwrap();
    let forget = || {
        let mut forget = sandbox.command(&["forget", &chat], &[]);
        forget.current_dir(&sandbox.root).output().unwrap()
    };
    let undo = "An undo of Fake's turn (\"swap\") was cut short";

    let kept = forget();
    assert_eq!(kept.status.code(), Some(1), "{}", stdout(&kept));
    assert_eq!(
        stderr(&kept),
        format!(
            "telmoni: {undo}. Put back: a.txt. Not put back: b.txt. Only this chat's snapshots \
             still hold what is to be in b.txt, so the chat is kept: telmoni resume reopens it, \
             and /undo then tries the rest again. {}\n",
            by_hand(&sandbox, &chat)
        )
    );

    std::fs::remove_dir_all(&sub).unwrap();
    let gone = forget();
    assert_eq!(gone.status.code(), Some(1), "{}", stdout(&gone));
    assert_eq!(
        stderr(&gone),
        format!(
            "telmoni: {undo}, and its folder {} is not there to tidy up in, so the chat is kept: \
             to forget it all the same, make an empty folder there first\n",
            sub.display()
        )
    );

    std::fs::create_dir(&sub).unwrap();
    let forgot = forget();
    assert!(forgot.status.success(), "{}", stderr(&forgot));
    assert_eq!(
        stdout(&forgot),
        format!(
            "({undo}. Put back: none. Not put back: a.txt, b.txt)\n✓ Forgot {chat}; each agent's \
             own record of its session is its own, and is kept\n"
        )
    );
    assert_eq!(std::fs::read_dir(&chats).unwrap().count(), 0);
}

#[test]
fn forget_keeps_a_chat_with_a_damaged_record() {
    let sandbox = Sandbox::new();
    let (chat, _) = swapped(&sandbox, false);
    let chats = killed_restoring(&sandbox, &chat, "undo", &["a.txt", "b.txt"]);
    let record = chats.join(format!("{chat}.jsonl"));
    let files = record.with_extension("files");
    std::fs::write(sandbox.work().join("a.txt"), "one\n").unwrap();
    let held = std::fs::read_to_string(&record).unwrap();
    let temporary = sandbox.work().join(".telmoni-put-back-7-9-1");
    std::fs::write(&temporary, "mine").unwrap();
    let begun = held.lines().last().unwrap();
    let bad_start = begun.replace("\"restoring\"", "\"restorinX\"");
    let bad_end = format!(
        "{begun}\n{}",
        r#"{"undo":1,"paths":["a.txt","b.txt",null]}"#
    );
    for (key, bad) in [
        ("\"cwd\"", "broken"),
        ("\"by\"", "{"),
        ("\"restoring\"", "broken"),
        ("\"cwd\"", "{}"),
        ("\"restoring\"", r#"{"restoring":"undo","of":1}"#),
        ("\"restoring\"", &bad_end),
        ("\"restoring\"", &bad_start),
    ] {
        let row = held.lines().find(|row| row.contains(key)).unwrap();
        let damaged = held.replacen(row, bad, 1);
        std::fs::write(&record, &damaged).unwrap();
        let result = sandbox.run(&["forget", &chat], &[]);
        assert_eq!(result.status.code(), Some(1), "{}", stdout(&result));
        let why = stderr(&result);
        for part in [
            "damaged",
            "by hand",
            record.to_str().unwrap(),
            files.to_str().unwrap(),
        ] {
            assert!(why.contains(part), "{why}");
        }
        assert_eq!(std::fs::read_to_string(&record).unwrap(), damaged);
        assert!(files.join("objects").is_dir());
        assert_eq!(std::fs::read_to_string(&temporary).unwrap(), "mine");
    }
}

#[test]
fn an_unreadable_chat_is_kept_and_resume_explains_why() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new();
    let (chat, _) = swapped(&sandbox, false);
    let chats = killed_restoring(&sandbox, &chat, "undo", &["a.txt", "b.txt"]);
    let record = chats.join(format!("{chat}.jsonl"));
    let files = record.with_extension("files");
    std::fs::write(sandbox.work().join("a.txt"), "one\n").unwrap();
    std::fs::set_permissions(&record, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&record).is_ok() {
        return; // The test may run as root.
    }
    let listed = sandbox.run(&["resume"], &[]);
    assert!(listed.status.success() && !stdout(&listed).contains(&chat));
    let kept = sandbox.run(&["forget", &chat], &[]);
    assert_eq!(kept.status.code(), Some(1), "{}", stdout(&kept));
    let why = stderr(&kept);
    assert!(
        why.contains(files.to_str().unwrap()) && why.contains("by hand"),
        "{why}"
    );
    assert!(record.is_file() && files.join("objects").is_dir());
    let resumed = sandbox.run(&["resume", &chat], &[]);
    assert_eq!(resumed.status.code(), Some(1));
    for result in [resumed, kept] {
        let why = stderr(&result);
        assert!(
            why.contains("could not read") && why.contains(record.to_str().unwrap()),
            "{why}"
        );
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

// A row is in the record once its newline is. An undo whose last row lacks
// it, whole as that looks, was cut short: so it is for the chat reopened,
// which marks the row for good and says what the undo had done, and for the
// chat forgotten, reopened first or not. The list shows the chat as before.
#[test]
fn an_undo_whose_last_row_lacks_its_newline_was_cut_short() {
    use support::{Step, opening};
    let undid = "The developer undid Fake's turn (\"swap\") in the files, putting 2 files back \
                 as before it: a.txt, b.txt";
    for reopens in [true, false] {
        let sandbox = Sandbox::new();
        let (chat, path) = swapped(&sandbox, true);
        let chats = sandbox.telmoni_dir().join("chats");
        let record = chats.join(format!("{chat}.jsonl"));
        let held = std::fs::read_to_string(&record).unwrap();
        let whole = held.strip_suffix('\n').unwrap();
        let last: serde_json::Value = serde_json::from_str(whole.lines().last().unwrap()).unwrap();
        assert_eq!((&last["undo"], &last["told"]), (&1.into(), &undid.into()));
        std::fs::write(&record, whole).unwrap();

        let listed = stdout(&sandbox.run(&["resume"], &[]));
        assert!(listed.contains("  1 message  Fake  swap\n"), "{listed}");
        if reopens {
            let mut again = opening();
            again.push(Step::UntilInputCloses);
            support::plant_agent(&sandbox.root.join("bin").join("opencode"), &again);
            let reopened = typed(&sandbox, &["resume", &chat], &path, b"");
            assert!(reopened.status.success(), "{}", stderr(&reopened));
            let cut = format!("{undid}; the chat was cut short in the middle of it");
            let drawn = stdout(&reopened);
            assert!(drawn.ends_with(&format!("({cut})\n")), "{drawn}");
            assert_eq!(
                stderr(&reopened),
                "(/redo takes that back; each agent is told when it is next sent a message)\n"
            );
            // The row is marked where it ends, and all before it is as it was.
            let now = std::fs::read_to_string(&record).unwrap();
            let since = now.strip_prefix(&format!("{whole}!\n"));
            let since: Vec<serde_json::Value> = since
                .unwrap_or_else(|| panic!("{now}"))
                .lines()
                .map(|row| serde_json::from_str(row).unwrap())
                .collect();
            assert!(since[0].get("reopened").is_some(), "{now}");
            let end = since.last().unwrap();
            assert_eq!((&end["undo"], &end["told"]), (&1.into(), &cut.into()));
            assert_eq!(end["paths"], serde_json::json!(["a.txt", "b.txt"]));
        }
        let forgot = sandbox.run(&["forget", &chat], &[]);
        assert!(forgot.status.success(), "{}", stderr(&forgot));
        // Reopened, the chat has finished with it, and has no more to say of it.
        let cut = if reopens {
            ""
        } else {
            "(An undo of Fake's turn (\"swap\") was cut short. Put back: a.txt, b.txt. Not put \
             back: none)\n"
        };
        assert_eq!(
            stdout(&forgot),
            format!(
                "{cut}✓ Forgot {chat}; each agent's own record of its session is its own, and is \
                 kept\n"
            )
        );
        let files =
            ["a.txt", "b.txt"].map(|name| std::fs::read_to_string(sandbox.work().join(name)));
        assert_eq!(files.map(Result::unwrap), ["one\n", "two\n"]);
        assert_eq!(std::fs::read_dir(&chats).unwrap().count(), 0);
    }
}

// An undo that could not write a file was not cut short, and is not said to
// be. The chat is forgotten without a word about it, but where it alone holds
// what that file had, or where its folder is not there to look in.
#[test]
fn an_undo_that_left_a_file_is_not_said_to_be_cut_short() {
    let undo = "telmoni: An undo of Fake's turn (\"go\") left some files as they were";
    let edited = ["old\n", "new\n"];
    for (a, b, gone) in [
        (edited, edited, false),
        (edited, edited, true),
        (["one\n", "two\n"], ["two\n", "one\n"], false),
    ] {
        let sandbox = Sandbox::new();
        let Some(chat) = half_undone(&sandbox, a, b) else {
            return;
        };
        if gone {
            std::fs::remove_dir_all(sandbox.work()).unwrap();
        }
        let forget = || {
            let mut forget = sandbox.command(&["forget", &chat], &[]);
            forget.current_dir(&sandbox.root).output().unwrap()
        };
        let mut forgot = forget();
        if gone {
            let folder = sandbox.work();
            assert_eq!(
                stderr(&forgot),
                format!(
                    "{undo}, and its folder {} is not there to look in, so the chat is kept: to \
                     forget it all the same, make an empty folder there first\n",
                    folder.display()
                )
            );
            std::fs::create_dir(folder).unwrap();
            forgot = forget();
        } else if a != b {
            assert_eq!(
                stderr(&forgot),
                format!(
                    "{undo}. Put back: a.txt. Not put back: ro/b.txt. Only this chat's snapshots \
                     still hold what is to be in ro/b.txt, so the chat is kept: telmoni resume \
                     reopens it, and /undo then tries the rest again. {}\n",
                    by_hand(&sandbox, &chat)
                )
            );
            std::fs::write(sandbox.work().join("ro/b.txt"), b[0]).unwrap();
            forgot = forget();
        }
        assert!(forgot.status.success(), "{}", stderr(&forgot));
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

// A chat whose record lacks its start is still the person's, and is not said
// to be none of theirs: it can't be reopened, and why is said. One that has no
// whole row, as a crash can leave a chat that had just begun, holds nothing
// and can be forgotten.
#[test]
fn a_chat_whose_record_lacks_its_start_is_not_said_to_be_no_chat() {
    for (start, goes_on) in [
        ("{\"chat\":1,\"cw", true),
        ("{\"chat\":1,\"cw", false),
        ("", false),
    ] {
        let sandbox = Sandbox::new();
        let (chat, path) = swapped(&sandbox, false);
        let chats = sandbox.telmoni_dir().join("chats");
        let record = chats.join(format!("{chat}.jsonl"));
        let held = std::fs::read_to_string(&record).unwrap();
        let (_, rest) = held.split_once('\n').unwrap();
        let rest = if goes_on {
            format!("\n{rest}")
        } else {
            String::new()
        };
        std::fs::write(&record, format!("{start}{rest}")).unwrap();

        let refused = typed(&sandbox, &["resume", &chat], &path, b"");
        assert_eq!(refused.status.code(), Some(1), "{}", stdout(&refused));
        assert_eq!(
            stderr(&refused),
            format!(
                "telmoni: the start of the chat's record {} is missing or damaged, so the chat \
                 cannot be reopened\n",
                record.display()
            )
        );
        let forgot = sandbox.run(&["forget", &chat], &[]);
        assert_eq!(forgot.status.success(), !goes_on, "{}", stderr(&forgot));
        assert_eq!(record.exists(), goes_on);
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

#[test]
fn forget_accepts_a_cut_short_row_with_or_without_the_reopen_marker() {
    use std::io::Write;
    for tail in [
        b"{\"cut\":\"\xf0".as_slice(),
        b"{\"cut\":\"\xf0!\n{\"reopened\":1}\n",
    ] {
        let sandbox = Sandbox::new();
        let (chat, _) = swapped(&sandbox, false);
        let record = sandbox
            .telmoni_dir()
            .join("chats")
            .join(format!("{chat}.jsonl"));
        std::fs::OpenOptions::new()
            .append(true)
            .open(record)
            .unwrap()
            .write_all(tail)
            .unwrap();
        let forgot = sandbox.run(&["forget", &chat], &[]);
        assert!(forgot.status.success(), "{}", stderr(&forgot));
    }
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

// An agent may have any name, the record's own word for the person too: what
// it says is not taken for the person's, where the chats are listed and where
// one is reopened.
#[test]
fn an_agent_called_developer_is_not_taken_for_the_person() {
    use support::{Step, opening};
    let sandbox = Sandbox::new();
    let program = sandbox.root.join("agent");
    support::plant_agent(&program, &hello_agent());
    let program = program.to_str().unwrap();
    let added = sandbox.run(&["agent", "add", "developer", "--command", program], &[]);
    assert!(added.status.success(), "{}", stderr(&added));
    let first = typed(&sandbox, &["chat"], "", b"hello\n");
    assert_eq!(stdout(&first), "Fake 1.0\nhi there\n", "{}", stderr(&first));
    let chat = sandbox.held();
    let listed = stdout(&sandbox.run(&["resume"], &[]));
    assert!(
        listed.contains(&format!("  {chat}  just now  1 message  Fake  hello\n")),
        "{listed}"
    );

    let mut again = opening();
    again.push(Step::UntilInputCloses);
    support::plant_agent(std::path::Path::new(program), &again);
    let reopened = typed(&sandbox, &["resume", &chat], "", b"/quit\n");
    let drawn = stdout(&reopened);
    assert!(
        drawn.contains("\n> hello (to Fake)\n[Fake]\nhi there\n"),
        "{drawn}"
    );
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

/// What `shown` has quoted under `heading`, as it was before it was quoted.
fn quoted_under(shown: &str, heading: &str) -> String {
    let (_, after) = shown
        .split_once(&format!("{heading}\n"))
        .unwrap_or_else(|| panic!("no {heading:?} in {shown}"));
    after
        .lines()
        .map_while(|line| line.strip_prefix("  | "))
        .map(|line| format!("{line}\n"))
        .collect()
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

/// `telmoni <line>`, a shell's line, at a terminal of its own, too wide to
/// fold a line: what is typed there is written to its input, and what it
/// shows is read from its output.
#[cfg(target_os = "linux")]
fn at_a_terminal(sandbox: &Sandbox, path: &str, line: &str) -> std::process::Child {
    at_a_terminal_after(sandbox, path, "/bin/stty cols 1000", line)
}

/// [`at_a_terminal`], the shell having done `first`.
#[cfg(target_os = "linux")]
fn at_a_terminal_after(
    sandbox: &Sandbox,
    path: &str,
    first: &str,
    line: &str,
) -> std::process::Child {
    use std::process::Stdio;
    // Dash can report 130 after Ctrl-C even when the chat exits cleanly.
    // Replace the shell for a plain chat, but keep it for pipelines and follow-up commands.
    let exec = if line == "chat" { "exec " } else { "" };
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

// Each message reaches the agent it names once, behind exactly what was shown
// for a yes and nothing else. ⚠ Every request each agent was sent is read, to
// where its input closes, and each prompt whole: a message sent twice, or to
// the wrong agent, shows nowhere else.
#[test]
fn each_message_reaches_its_agent_once_behind_what_was_shown() {
    use support::{opening, opening_as, prompts};
    let sandbox = Sandbox::new();
    let (first, second) = (
        sandbox.root.join("to-first"),
        sandbox.root.join("to-second"),
    );
    let steps = answering(&first, opening(), &["a plan", "carried on"]);
    let path = added_agent(&sandbox, &steps);
    let opening = opening_as("Other", serde_json::Value::Null);
    let steps = answering(&second, opening, &["it holds", "agreed"]);
    another_agent(&sandbox, &path, "other", &steps);
    let out = typed(
        &sandbox,
        &["chat"],
        &path,
        b"plan it\n/other review\nyes\n/opencode go on\nyes\n/other and now\nyes\n",
    );
    assert!(out.status.success(), "{}", stderr(&out));

    let asked = stderr(&out);
    let shown = quoted_under(
        &asked,
        "Before your message, Other would be sent this to catch it up:",
    );
    assert!(
        shown.contains("- #1 The developer, to Fake: plan it\n"),
        "{shown}"
    );
    let sent = prompts(&second);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0], [shown.as_str(), "review"]);
    // From then on it is sent only what it missed, shown for a yes as before.
    assert_eq!(sent[1].len(), 2, "{sent:?}");
    assert_eq!(sent[1][1], "and now");
    let missed = &sent[1][0];
    let (_, later) = asked.rsplit_once("Before your message, Other").unwrap();
    let shown = quoted_under(
        &format!("Other{later}"),
        "Other would be sent this to catch it up:",
    );
    assert_eq!(*missed, shown);
    assert!(
        missed.contains(
            "- #5 The developer, to Fake: go on\n- #6 Fake answered, in full:\n> carried on\n"
        ) && !missed.contains("plan it")
            && !missed.contains("it holds"),
        "{missed}"
    );
    let sent = prompts(&first);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0], ["plan it"]);
    assert_eq!(sent[1].len(), 2, "{sent:?}");
    assert_eq!(sent[1][1], "go on");
    let missed = &sent[1][0];
    assert!(
        missed.contains(
            "- #3 The developer, to Other: review\n- #4 Other answered, in full:\n> it holds\n"
        ) && !missed.contains("a plan"),
        "{missed}"
    );
}

#[test]
fn each_address_chooses_who_gets_the_follow_up() {
    use support::{opening_as, prompts};

    let sandbox = Sandbox::new();
    let bin = sandbox.root.join("bin");
    let path = bin.to_str().unwrap();
    let agents = [
        ("claude-acp", "claude-agent-acp", "Claude"),
        ("codex-acp", "codex-acp", "Codex"),
        ("antigravity-acp", "agy", "Antigravity"),
    ];
    for (id, command, title) in agents {
        let steps = answering(
            &sandbox.root.join(id),
            opening_as(title, serde_json::Value::Null),
            &["received", "continued"],
        );
        support::plant_agent(&bin.join(command), &steps);
        let added = sandbox.run(&["agent", "add", id], &[("PATH", path)]);
        assert!(added.status.success(), "{}", stderr(&added));
    }
    let out = typed(
        &sandbox,
        &["chat"],
        path,
        b"@codex one\ntwo\n@agy three\nyes\nfour\n@claude five\nyes\nsix\n",
    );
    assert!(out.status.success(), "{}", stderr(&out));
    for (id, expected) in [
        ("codex-acp", ["one", "two"]),
        ("antigravity-acp", ["three", "four"]),
        ("claude-acp", ["five", "six"]),
    ] {
        let sent = prompts(&sandbox.root.join(id));
        let messages: Vec<_> = sent.iter().map(|p| p.last().unwrap().as_str()).collect();
        assert_eq!(messages, expected, "{id} {sent:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_screen_shows_the_address_before_the_turn_begins() {
    use std::io::Write;

    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let begin = "export TERM=xterm; /bin/stty rows 8 cols 32";
    let mut chat = at_a_terminal_after(&sandbox, &path, begin, "chat --screen");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    read_until(&screen, "Fake 1.0");
    keys.write_all(b"@opencode hello\n").unwrap();
    let output = read_until(&screen, "hi there");
    let (_, after) = output.split_once("@opencode is the agent Fake").unwrap();
    // In a frame of its own.
    assert!(after.contains("\x1b[?2026h"), "{output}");
    keys.write_all(b"/quit\n").unwrap();
    assert!(output_of(chat).status.success());
}

// `@` reaches an agent by the name of the program that people start it with,
// as `/` does: Antigravity's is `agy`, and its ID is another.
#[test]
fn an_agent_is_reached_by_the_name_of_its_program() {
    use support::{opening, opening_as, prompts};
    let sandbox = Sandbox::new();
    let sent = sandbox.root.join("sent");
    let path = added_agent(
        &sandbox,
        &answering(&sandbox.root.join("first"), opening(), &[]),
    );
    let program = sandbox.root.join("bin/agy");
    let opening = opening_as("Antigravity", serde_json::Value::Null);
    support::plant_agent(&program, &answering(&sent, opening, &["seen", "again"]));
    let added = sandbox.run(&["agent", "add", "antigravity-acp"], &[("PATH", &path)]);
    assert!(added.status.success(), "{}", stderr(&added));
    let out = typed(&sandbox, &["chat"], &path, b"@agy look\n/agy and there\n");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        stderr(&out),
        "(@agy is the agent Antigravity)\n(starting Antigravity)\n"
    );
    assert_eq!(stdout(&out), "Fake 1.0\n(now Antigravity)\nseen\nagain\n");
    assert_eq!(prompts(&sent), [["look"], ["and there"]]);
}

#[test]
fn a_long_gap_is_shortened_again_on_retry_after_reopening() {
    use support::{Step, expect, opening, opening_as, prompts};
    let sandbox = Sandbox::new();
    let edge = "x".repeat(400);
    let plan = format!("{edge}\nWe agreed to stream rows.\nReason: exports exceed RAM.\n{edge}");
    let bulk = "y".repeat(13_130);
    let path = added_agent(
        &sandbox,
        &answering(
            &sandbox.root.join("first"),
            opening(),
            &["We agreed on HIDDEN.", &plan, &bulk, &bulk, &bulk],
        ),
    );
    let sent = sandbox.root.join("sent");
    let other = || opening_as("Other", serde_json::Value::Null);
    let mut fails = vec![Step::Keep(sent.clone())];
    fails.extend(other());
    fails.extend([expect(r#""method":"session/prompt""#), Step::Exit(2)]);
    another_agent(&sandbox, &path, "other", &fails);
    let input = b"plan\ngo on\ngo on\ngo on\ngo on\n/exclude 2 @other\n";
    let seed = typed(&sandbox, &["chat"], &path, input);
    assert!(seed.status.success(), "{}", stderr(&seed));
    let chat = sandbox.held();
    let cut = typed(
        &sandbox,
        &["resume", &chat, "--agent", "other"],
        &path,
        b"build\nyes\n",
    );
    assert_eq!(cut.status.code(), Some(1));
    support::plant_agent(
        &sandbox.root.join("other"),
        &answering(&sent, other(), &["ok", "ok"]),
    );
    let retry = typed(
        &sandbox,
        &["resume", &chat],
        &path,
        b"/retry\nyes\nfollow up\n",
    );
    assert!(retry.status.success(), "{}", stderr(&retry));
    let sent = prompts(&sent);
    assert_eq!(sent.len(), 3);
    for (attempt, output, before) in [(&sent[0], &cut, "your"), (&sent[1], &retry, "the")] {
        let heading = format!("Before {before} message, Other would be sent this to catch it up:");
        assert_eq!(attempt[0], quoted_under(&stderr(output), &heading));
        assert_eq!(attempt[1], "build");
        assert!(!attempt[0].contains("HIDDEN"));
        assert!(
            attempt[0].contains("> We agreed to stream rows.\n> Reason: exports exceed RAM.\n")
        );
        assert!(!attempt[0].contains(&edge));
    }
    assert_eq!(sent[2], ["follow up"]);
    let copy = sandbox
        .telmoni_dir()
        .join(format!("shared/other/{chat}.md"));
    let copy = std::fs::read_to_string(copy).unwrap();
    assert!(copy.contains(&edge) && !copy.contains("HIDDEN"));
}

// A message whose delivery was cut short is sent again only by a yes, with
// what the new session lacks, and never as something that happened before it:
// however often it is tried, and in what follows once it is through.
#[test]
fn a_message_tried_again_is_no_part_of_what_the_agent_is_told() {
    use support::{Step, expect, opening, prompts};
    let sandbox = Sandbox::new();
    let sent = sandbox.root.join("sent");
    let path = added_agent(&sandbox, &answering(&sent, opening(), &["reply"]));
    let agent = sandbox.root.join("bin").join("opencode");
    let begun = typed(&sandbox, &["chat"], &path, b"seed\n");
    assert!(begun.status.success(), "{}", stderr(&begun));
    let chat = sandbox.held();

    let mut dies = vec![Step::Keep(sent.clone())];
    dies.extend(opening());
    dies.extend([expect(r#""method":"session/prompt""#), Step::Exit(2)]);
    support::plant_agent(&agent, &dies);
    for input in ["again\nyes\n", "/retry\nyes\n"] {
        let cut = typed(&sandbox, &["resume", &chat], &path, input.as_bytes());
        assert_eq!(cut.status.code(), Some(1), "{input}: {}", stdout(&cut));
    }
    support::plant_agent(
        &agent,
        &answering(&sent, opening(), &["done now", "and this"]),
    );
    let input = b"/retry\nyes\nfollow up\n/retry\n";
    let through = typed(&sandbox, &["resume", &chat], &path, input);
    assert!(through.status.success(), "{}", stderr(&through));
    let said = stderr(&through);
    assert!(said.contains("(no interrupted handoff to retry)"), "{said}");

    let sent = prompts(&sent);
    assert_eq!(sent.len(), 5, "{sent:?}");
    assert_eq!(sent[0], ["seed"]);
    for tried in &sent[1..4] {
        assert_eq!(tried.len(), 2, "{sent:?}");
        assert_eq!(tried[1], "again");
        let told = &tried[0];
        assert!(
            told.contains(
                "- #1 The developer, to Fake: seed\n- #2 Fake answered, in full:\n> reply\n"
            ) && !told.contains("again\n"),
            "{told}"
        );
    }
    let warned = |told: &str| told.contains("may have reached you before");
    assert!(!warned(&sent[1][0]) && warned(&sent[2][0]), "{sent:?}");
    // What was sent the last time is what was shown for the yes.
    let shown = quoted_under(
        &said,
        "Before the message, Fake would be sent this to catch it up:",
    );
    assert_eq!(sent[3][0], shown);
    assert_eq!(sent[4], ["follow up"]);
}

// ⚠ What a pipe sends behind a message that did not get to its agent is for that
// one, and goes to no other. Once the message is tried again and gets there, what
// follows goes there too.
#[test]
fn what_follows_a_message_tried_again_goes_to_its_agent() {
    use support::{Step, chunk, done, expect, opening, opening_as, prompts, shell};
    let sandbox = Sandbox::new();
    let [first, second] = ["to-first", "to-second"].map(|name| sandbox.root.join(name));
    let path = added_agent(&sandbox, &answering(&first, opening(), &["a plan"]));
    let mut steps = vec![Step::Keep(second.clone())];
    steps.extend(opening_as("Other", serde_json::Value::Null));
    steps.extend([
        expect(r#""method":"session/prompt""#),
        // Its first process ends in its first turn.
        shell("[ -e ../ran ] || { : >../ran; exit 1; }"),
        chunk("looked"),
        done(3, "end_turn"),
        expect(r#""method":"session/prompt""#),
        chunk("that too"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    another_agent(&sandbox, &path, "other", &steps);
    let lines = b"task\n/other look\nyes\nfor Other alone\n/retry\nyes\nand this\n";
    let out = typed(&sandbox, &["chat"], &path, lines);
    assert!(out.status.success(), "{}", stderr(&out));
    let said = stderr(&out);
    assert_eq!(said.matches("(not sent: ").count(), 1, "{said}");
    let kept_back = "(not sent: \"for Other alone\". It was for Other, and Fake works here;";
    assert!(said.contains(kept_back), "{said}");
    let sent = prompts(&second);
    let messages: Vec<&str> = sent.iter().map(|sent| &**sent.last().unwrap()).collect();
    assert_eq!(messages, ["look", "look", "and this"], "{said}");
    assert_eq!(prompts(&first), [["task"]]);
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

// The protocol has an agent say how a turn ended. ⚠ An answer that does not
// is no word that the message arrived: nothing is sent again by itself, and
// it can be tried again.
#[test]
fn an_answer_that_says_nothing_leaves_the_delivery_unknown() {
    use serde_json::json;
    use support::{Step, expect, opening, opening_as, prompts};
    for (answer, why) in [
        (
            json!({ "jsonrpc": "2.0", "id": 3 }),
            "its answer held neither a result nor an error",
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 3, "result": null }),
            "the agent did not say how it ended",
        ),
        (
            json!({ "jsonrpc": "2.0", "id": 3, "result": {} }),
            "the agent did not say how it ended",
        ),
    ] {
        let sandbox = Sandbox::new();
        let (first, second) = (
            sandbox.root.join("to-first"),
            sandbox.root.join("to-second"),
        );
        let path = added_agent(&sandbox, &answering(&first, opening(), &["reply"]));
        let mut steps = vec![Step::Keep(second.clone())];
        steps.extend(opening_as("Other", serde_json::Value::Null));
        steps.extend([
            expect("session/prompt"),
            Step::Send(answer),
            Step::UntilInputCloses,
        ]);
        another_agent(&sandbox, &path, "other", &steps);
        let input = b"task\n/other check\nyes\n/handoff\n/retry\nno\n";
        let out = typed(&sandbox, &["chat"], &path, input);
        assert!(out.status.success(), "{}", stderr(&out));
        let (drawn, asked) = (stdout(&out), stderr(&out));
        assert!(
            drawn.contains(&format!(
                "(this turn did not finish: {why})\n(back to Fake: Other's turn failed)\n"
            )),
            "{drawn}"
        );
        assert!(
            drawn.contains("(last handoff from opencode to other: delivery unknown.")
                && !drawn.contains("the receiving agent answered"),
            "{drawn}"
        );
        assert!(
            asked.contains("Saved message:\n  | check\n? Send this to Other?"),
            "{asked}"
        );
        assert!(
            drawn.ends_with("(retry cancelled; still Fake)\n"),
            "{drawn}"
        );
        assert_eq!(prompts(&second).len(), 1);
        assert_eq!(prompts(&first), [["task"]]);
        // Reopened, it is with the agent it went back to.
        let again = typed(&sandbox, &["resume", &sandbox.held()], &path, b"");
        assert!(again.status.success(), "{}", stderr(&again));
        let drawn = stdout(&again);
        assert!(drawn.starts_with("Fake 1.0\n(reopened: "), "{drawn}");
    }
}

// ⚠ A message is for the model it names. An agent whose session offers no
// such model, or that will not change to it, is sent nothing, and nor is
// what was typed behind it sent to whoever stayed.
#[test]
fn a_message_for_a_model_reaches_no_other() {
    use serde_json::{Value, json};
    use support::{Step, expect, offering, opening, opening_as, prompts, shell};
    let beta = offering("beta", &[("beta", "Beta")]);
    let alpha = offering("alpha", &[("alpha", "Alpha")]);
    // Asked with no session open it offers Beta, and a session has `offered`.
    let differs = |offered: &Value| {
        let told = json!({ "jsonrpc": "2.0", "id": 2, "result": { "configOptions": beta } });
        vec![
            expect(r#""method":"initialize""#),
            Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": {
                "protocolVersion": 1,
                "agentInfo": { "name": "other", "title": "Other", "version": "1.0" },
                "agentCapabilities": { "sessionCapabilities": { "options": {} } },
            }})),
            expect(r#""method":"session/"#),
            shell(&format!(
                "case \"$line\" in *session/options*) printf '%s\\n' '{told}'; \
                 /bin/cat >/dev/null; exit 0 ;; esac"
            )),
            Step::Send(json!({ "jsonrpc": "2.0", "id": 2,
                "result": { "sessionId": "s1", "configOptions": offered } })),
        ]
    };
    let mut refuses = opening_as(
        "Other",
        offering("alpha", &[("alpha", "Alpha"), ("beta", "Beta")]),
    );
    refuses.extend([
        expect(r#""value":"beta""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32602, "message": "unavailable" } })),
    ]);
    for (steps, input, why, wanted) in [
        (
            differs(&Value::Null),
            "/other/beta hello\n",
            "(Other offers no choice of model here)\n(nothing was sent; still Fake)\n",
            "other · Beta",
        ),
        (
            differs(&alpha),
            "/other/beta hello\n",
            "(Other offers no model `beta` here)\n(nothing was sent; still Fake)\n",
            "other · Beta",
        ),
        (
            refuses,
            "/other\n/opencode\n/model other/beta\n",
            "(the agent did not change the model: unavailable)\n(still Fake)\n",
            "Other · Beta",
        ),
    ] {
        let sandbox = Sandbox::new();
        let (first, second) = (
            sandbox.root.join("to-first"),
            sandbox.root.join("to-second"),
        );
        let path = added_agent(&sandbox, &answering(&first, opening(), &["mine"]));
        let mut kept = vec![Step::Keep(second.clone())];
        kept.extend(steps);
        kept.push(Step::UntilInputCloses);
        another_agent(&sandbox, &path, "other", &kept);
        let input = format!("{input}for the other\n/opencode for you\n");
        let out = typed(&sandbox, &["chat"], &path, input.as_bytes());
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(stdout(&out).contains(why), "{}", stdout(&out));
        assert!(
            stderr(&out).contains(&format!(
                "(not sent: \"for the other\". It was for {wanted}, and Fake works here;"
            )),
            "{}",
            stderr(&out)
        );
        assert_eq!(prompts(&second), [[""; 0]; 0], "{}", stdout(&out));
        assert_eq!(prompts(&first), [["for you"]]);
    }
}

// ⚠ What an agent says of another session of its own, or of a turn that has
// ended, is no part of the answer it is giving now: neither its text, nor
// what it asks to be allowed.
#[test]
fn only_what_is_said_in_a_turn_is_its_answer() {
    use serde_json::json;
    use support::{Step, done, expect, expect_all, opening, update};
    let sandbox = Sandbox::new();
    let of_another = |method: &str, id: Option<&str>, more: serde_json::Value| {
        let mut params = json!({ "sessionId": "old" });
        params
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let mut message = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        if let Some(id) = id {
            message["id"] = json!(id);
        }
        Step::Send(message)
    };
    let part_of = |message: &str, text: &str| {
        update(
            "agent_message_chunk",
            json!({ "messageId": message, "content": { "type": "text", "text": text } }),
        )
    };
    let change = json!([{ "type": "diff", "path": "/late", "oldText": null, "newText": "x\n" }]);
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"first""#),
        of_another(
            "session/update",
            None,
            json!({ "update": { "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "another session" } } }),
        ),
        of_another(
            "session/request_permission",
            Some("p1"),
            json!({ "toolCall": { "toolCallId": "t1", "title": "Their own business" },
                "options": [{ "optionId": "go", "name": "Allow", "kind": "allow_once" }] }),
        ),
        expect_all(&[r#""id":"p1""#, r#""outcome":"cancelled""#]),
        update(
            "tool_call",
            json!({ "toolCallId": "c1", "title": "Edit late" }),
        ),
        part_of("m1", "one"),
        done(3, "end_turn"),
        // Just behind the end of its turn, and so part of it.
        part_of("m1", ", and its tail"),
        expect(r#""text":"second""#),
        // Long after: drawn, as it was said, and credited to no other answer.
        part_of("m1", "[late]\n"),
        update(
            "tool_call_update",
            json!({ "toolCallId": "c1", "status": "completed", "content": change }),
        ),
        part_of("m2", "two"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    another_agent(&sandbox, &path, "other", &opening());
    let out = typed(&sandbox, &["chat"], &path, b"first\nsecond\n/brief other\n");
    assert!(out.status.success(), "{}", stderr(&out));
    let (drawn, asked) = (stdout(&out), stderr(&out));
    // So is the end of a call that its turn left unfinished, once what is
    // being said has been.
    assert!(
        drawn.starts_with(
            "Fake 1.0\n· Edit late\none, and its tail\n[late]\ntwo\n\
             (Fake finished this in the background)\n· Edit late\n± /late\n  + x\n\
             other would be"
        ),
        "{drawn}"
    );
    assert!(!asked.contains("Their own business"), "{asked}");
    assert!(
        drawn.contains(
            "  | - #2 Fake answered, in full:\n  | > one, and its tail\n  | - #3 The developer, to \
             Fake: second\n  | - #4 Fake answered, in full:\n  | > two\n"
        ) && !drawn.contains("Files the agents changed"),
        "{drawn}"
    );
}

// An agent that reads nothing holds up no chat: a message it does not take
// is stopped as any turn is, and the next Ctrl-C ends the chat, which can be
// reopened.
#[test]
fn two_interrupts_end_a_chat_whose_agent_reads_nothing() {
    use std::io::Write;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    use support::{opening, shell};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.push(shell("while :; do /bin/sleep 3600; done"));
    let path = added_agent(&sandbox, &steps);
    let mut chat = sandbox
        .command(&["chat"], &[("PATH", &path)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = chat.stdin.take().unwrap();
    let drawn = chat.stdout.take().unwrap();
    read_until(&drawn, "Fake 1.0\n");
    // More than any pipe takes with nobody at the other end.
    input.write_all(&[b'a'; 2 << 20]).unwrap();
    input.write_all(b"\n").unwrap();
    let folder = sandbox.telmoni_dir().join("chats");
    let record = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|e| e == "jsonl"))
        .unwrap();
    // Sent once the record has it.
    let until = Instant::now() + Duration::from_secs(10);
    while std::fs::metadata(&record).unwrap().len() < 2 << 20 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    let interrupt = || {
        let sent = Command::new("/bin/kill")
            .args(["-INT", &chat.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
    };
    interrupt();
    let (told, tells) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        read_until(&drawn, "interrupt again to end the chat)\n");
        let _ = told.send(());
    });
    let told = tells.recv_timeout(Duration::from_secs(10));
    interrupt();
    let ended = ended_within(&mut chat, Duration::from_secs(20));
    assert!(told.is_ok(), "the first interrupt was not taken");
    assert_eq!(ended.and_then(|status| status.code()), Some(0));
    support::plant_agent(&sandbox.root.join("bin").join("opencode"), &hello_agent());
    let again = typed(&sandbox, &["resume", &sandbox.held()], &path, b"/quit\n");
    assert!(again.status.success(), "{}", stderr(&again));
    assert!(
        stdout(&again).contains("(reopened: 1 message before this"),
        "{}",
        stdout(&again)
    );
}

// What an agent started ends with the chat, however the chat ends, and
// wherever that has gone: into a session of its own, its parent gone too, as
// a server left running in the background is.
#[cfg(target_os = "linux")]
#[test]
fn what_left_the_agents_group_ends_with_the_chat() {
    use std::process::Stdio;
    use std::time::Duration;
    use support::{Step, opening, shell};
    for killed in [false, true] {
        let sandbox = Sandbox::new();
        let held_open = sandbox.root.join("held");
        support::fifo(&held_open);
        let mut steps = opening();
        steps.extend([
            // It ends by itself long after the test has given up on it.
            shell(&format!(
                "/usr/bin/setsid /bin/sh -c '(exec 3>\"{}\"; i=0; while [ $i -lt 40 ]; do \
                 /bin/sleep 1; i=$((i+1)); done) &' </dev/null >/dev/null 2>&1",
                held_open.display()
            )),
            Step::UntilInputCloses,
        ]);
        let path = added_agent(&sandbox, &steps);
        let mut chat = sandbox
            .command(&["chat"], &[("PATH", &path)])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Opening it returns once what the agent started holds the other end.
        let mut reader = std::fs::File::open(&held_open).unwrap();
        if killed {
            chat.kill().unwrap();
        }
        drop(chat.stdin.take());
        assert!(ended_within(&mut chat, PATIENCE).is_some());
        let (over, waits) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = std::io::Read::read_to_end(&mut reader, &mut Vec::new());
            let _ = over.send(());
        });
        assert!(
            waits.recv_timeout(Duration::from_secs(15)).is_ok(),
            "still running, the chat killed: {killed}"
        );
    }
}

// A terminal that goes away, its window closed or its connection lost, ends
// the chat and all its agent started, and the turn it was in is kept as far
// as it went, for the chat to be reopened. ⚠ Where the hang-up is ignored, as
// below `nohup`, nobody is left to stop the turn with Ctrl-C.
#[cfg(target_os = "linux")]
#[test]
fn a_terminal_that_goes_away_ends_the_chat_and_all_its_agent_started() {
    use std::io::Write;
    use std::time::Duration;
    use support::{Step, chunk, expect, opening};
    for ignored in [false, true] {
        let sandbox = Sandbox::new();
        let held_open = sandbox.root.join("held");
        support::fifo(&held_open);
        let mut steps = opening();
        steps.push(Step::HoldOpen(held_open.clone()));
        steps.extend([expect(r#""text":"hello""#), chunk("hi there")]);
        steps.push(Step::UntilInputCloses);
        let path = added_agent(&sandbox, &steps);
        let first = if ignored { "trap '' HUP" } else { ":" };
        let mut terminal = at_a_terminal_after(&sandbox, &path, first, "chat");
        let mut keys = terminal.stdin.take().unwrap();
        let screen = terminal.stdout.take().unwrap();
        read_until(&screen, "> ");
        keys.write_all(b"hello\n").unwrap();
        read_until(&screen, "hi there");
        let mut reader = std::fs::File::open(&held_open).unwrap();
        // The terminal is this process's: with it gone, so is that.
        terminal.kill().unwrap();
        terminal.wait().unwrap();
        let (over, waits) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = std::io::Read::read_to_end(&mut reader, &mut Vec::new());
            let _ = over.send(());
        });
        let ended = waits.recv_timeout(Duration::from_secs(8));
        assert!(
            ended.is_ok(),
            "what the agent started is still running, the hang-up ignored: {ignored}"
        );
        // The chat's process is no child of this one: its lock says that it
        // has ended, which can be after its agent has.
        let lock = sandbox
            .telmoni_dir()
            .join("chats")
            .join(format!("{}.lock", sandbox.held()));
        let lock = std::fs::File::open(lock).unwrap();
        let begun = std::time::Instant::now();
        while lock.try_lock().is_err() {
            assert!(
                begun.elapsed() < Duration::from_secs(8),
                "the chat is still running, the hang-up ignored: {ignored}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(lock);

        let mut again = opening();
        again.push(Step::UntilInputCloses);
        support::plant_agent(&sandbox.root.join("bin").join("opencode"), &again);
        let reopened = typed(&sandbox, &["resume", &sandbox.held()], &path, b"");
        assert!(reopened.status.success(), "{}", stderr(&reopened));
        let drawn = stdout(&reopened);
        assert!(
            drawn.contains("> hello (to Fake)\n[Fake]\nhi there\n"),
            "the hang-up ignored: {ignored}: {drawn}"
        );
    }
}

// Told to end by a signal, a chat ends as pressing Ctrl-C twice ends it, its
// turn kept as far as it went. A hang-up it was started to ignore ends nothing.
#[cfg(target_os = "linux")]
#[test]
fn a_chat_told_to_end_keeps_its_turn_as_far_as_it_went() {
    use std::io::Write;
    use std::process::Stdio;
    use std::time::Duration;
    use support::{Step, chunk, done, expect, opening};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"one""#),
        chunk("all of it\n"),
        done(3, "end_turn"),
        expect(r#""text":"two""#),
        chunk("half of it\n"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let line = format!("trap '' HUP; exec '{}' chat", env!("CARGO_BIN_EXE_telmoni"));
    let mut chat = Command::new("/bin/sh")
        .args(["-c", &line])
        .current_dir(sandbox.work())
        .env_clear()
        .env("HOME", sandbox.home())
        .env("PATH", &path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut typed_to = chat.stdin.take().unwrap();
    let drawn = chat.stdout.take().unwrap();
    let id = chat.id().to_string();
    let told = |signal: &str| {
        let sent = Command::new("/bin/kill").args([signal, &id]).status();
        assert!(sent.unwrap().success());
    };
    typed_to.write_all(b"one\n").unwrap();
    read_until(&drawn, "all of it\n");
    told("-HUP");
    typed_to.write_all(b"two\n").unwrap();
    read_until(&drawn, "half of it\n");
    told("-TERM");
    let ended = ended_within(&mut chat, Duration::from_secs(20));
    assert_eq!(ended.and_then(|status| status.code()), Some(0));

    let mut again = opening();
    again.push(Step::UntilInputCloses);
    support::plant_agent(&sandbox.root.join("bin").join("opencode"), &again);
    let reopened = typed(&sandbox, &["resume", &sandbox.held()], &path, b"");
    let drawn = stdout(&reopened);
    assert!(
        drawn.contains("> two (to Fake)\n[Fake]\nhalf of it\n"),
        "{drawn}"
    );
}

// The process that keeps an agent can be ended by itself, as by the system or
// by somebody ending all that is `telmoni`: the chat says that the agent has
// stopped, and nothing is left running. ⚠ Asked to end, the keeper still ends
// what has left the agent's group. Killed, it cannot, and the chat ends the
// group.
#[cfg(target_os = "linux")]
#[test]
fn a_keeper_that_is_ended_leaves_no_agent_running() {
    use std::process::Stdio;
    use std::time::Duration;
    use support::{Step, opening, shell};
    for signal in ["TERM", "KILL"] {
        let sandbox = Sandbox::new();
        let held_open = sandbox.root.join("held");
        support::fifo(&held_open);
        let mut steps = opening();
        steps.push(shell("echo $PPID >keeper"));
        steps.push(if signal == "TERM" {
            shell(&format!(
                "/usr/bin/setsid /bin/sh -c '(exec 3>\"{}\"; i=0; while [ $i -lt 40 ]; do \
                 /bin/sleep 1; i=$((i+1)); done) &' </dev/null >/dev/null 2>&1",
                held_open.display()
            ))
        } else {
            Step::HoldOpen(held_open.clone())
        });
        steps.push(Step::UntilInputCloses);
        let path = added_agent(&sandbox, &steps);
        let mut chat = sandbox
            .command(&["chat"], &[("PATH", &path)])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = std::fs::File::open(&held_open).unwrap();
        let keeper = std::fs::read_to_string(sandbox.work().join("keeper")).unwrap();
        let sent = Command::new("/bin/kill")
            .args([&format!("-{signal}"), keeper.trim()])
            .status()
            .unwrap();
        assert!(sent.success());
        let ended = ended_within(&mut chat, Duration::from_secs(20));
        assert_eq!(ended.and_then(|status| status.code()), Some(1), "{signal}");
        let mut told = String::new();
        let mut said = chat.stderr.take().unwrap();
        std::io::Read::read_to_string(&mut said, &mut told).unwrap();
        assert!(told.contains("the agent stopped"), "{signal}: {told}");
        let (over, waits) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = std::io::Read::read_to_end(&mut reader, &mut Vec::new());
            let _ = over.send(());
        });
        assert!(
            waits.recv_timeout(Duration::from_secs(8)).is_ok(),
            "still running, its keeper sent {signal}"
        );
    }
}

// An agent is started as from a shell: what the chat holds back to hear
// Ctrl-C itself is held back from no agent, nor from what that runs.
#[cfg(target_os = "linux")]
#[test]
fn no_signal_is_held_back_from_an_agent() {
    let sandbox = Sandbox::new();
    let mut steps = vec![support::shell(
        "while read -r name value; do [ \"$name\" = SigBlk: ] && echo \"$value\"; done \
         </proc/self/status >blocked",
    )];
    steps.extend(hello_agent());
    let path = added_agent(&sandbox, &steps);
    let out = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert_eq!(stdout(&out), "Fake 1.0\nhi there\n", "{}", stderr(&out));
    let blocked = std::fs::read_to_string(sandbox.work().join("blocked")).unwrap();
    assert_eq!(blocked, "0000000000000000\n");
}

// A chat asks on its error output. Where a person types and that goes where
// they would not see it, no chat is held: a line of theirs could answer what
// nobody has read. ⚠ Through one pipe with the answers it is still seen.
#[cfg(target_os = "linux")]
#[test]
fn a_chat_whose_questions_would_go_unseen_is_not_held() {
    use std::io::Write;
    use std::time::Duration;
    let sandbox = Sandbox::new();
    let mut steps = vec![support::shell(": >started")];
    steps.extend(hello_agent());
    let path = added_agent(&sandbox, &steps);
    let started = sandbox.work().join("started");
    for line in ["chat 2>told", "chat >told 2>&1"] {
        let mut chat = at_a_terminal(&sandbox, &path, line);
        let ended = ended_within(&mut chat, Duration::from_secs(8));
        assert_eq!(ended.and_then(|status| status.code()), Some(1), "{line}");
        let told = std::fs::read_to_string(sandbox.work().join("told")).unwrap();
        assert!(told.contains("its questions"), "{line}: {told}");
        assert!(!started.exists(), "{line}");
    }
    assert!(!sandbox.telmoni_dir().join("chats").exists());

    let mut chat = at_a_terminal(&sandbox, &path, "chat 2>&1 | /bin/cat");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    read_until(&screen, "> ");
    keys.write_all(b"hello\n").unwrap();
    read_until(&screen, "hi there\r\n");
    keys.write_all(b"/quit\n").unwrap();
    let ended = ended_within(&mut chat, Duration::from_secs(8));
    assert_eq!(ended.and_then(|status| status.code()), Some(0));
}

// Two chats in one folder: the second's agent is sent nothing while the
// first's works, and who that is is said. Each takes back what its own agent
// changed: ⚠ the other's work, and a file changed since by the other or by a
// program that heeds nobody, stay as they are and are named. Forgetting one
// leaves the other all it had.
#[test]
fn two_chats_in_one_folder_take_turns_and_leave_each_others_work_alone() {
    use std::io::Write;
    use std::process::Stdio;
    use support::{Step, done, edit, expect, opening, opening_as, shell};
    let sandbox = Sandbox::new();
    sandbox.checkout();
    let work = sandbox.work();
    std::fs::write(work.join("both.txt"), "one\n").unwrap();
    let (edited, go_on) = (sandbox.root.join("edited"), sandbox.root.join("go-on"));
    support::fifo(&edited);
    support::fifo(&go_on);
    let turn = |edits: [Step; 2], waits: Option<Step>, said: &str| {
        let mut steps = vec![expect(r#""method":"session/prompt""#)];
        steps.extend(edits);
        steps.extend(waits);
        steps.extend([
            support::chunk(said),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        steps
    };
    let mut first = opening();
    first.extend(turn(
        [
            edit("first.txt", None, "first\n"),
            edit("both.txt", Some("one\n"), "two\n"),
        ],
        // It says that it has edited, and works on until it is told.
        Some(shell(&format!(
            "echo >'{}'; read -r line <'{}'",
            edited.display(),
            go_on.display()
        ))),
        "first is done\n",
    ));
    let path = added_agent(&sandbox, &first);
    let to_second = sandbox.root.join("to-second");
    let mut second = vec![Step::Keep(to_second.clone())];
    second.extend(opening_as("Other", serde_json::Value::Null));
    second.extend(turn(
        [
            edit("second.txt", None, "second\n"),
            edit("both.txt", Some("by hand\n"), "three\n"),
        ],
        None,
        "second is done\n",
    ));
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
    let (one, mut keys_of_one) = chat("opencode");
    // Opening each returns once the agent has opened its other end.
    std::fs::read(&edited).unwrap();
    let first_chat = sandbox.held();
    let (two, mut keys_of_two) = chat("other");
    let waits = read_until(two.stderr.as_ref().unwrap(), "Ctrl-C stops waiting)\n");
    let who = format!("(Fake is at work in this folder, in chat {first_chat}, begun ");
    assert!(waits.contains(&who), "{waits}");
    // What works here outside Telmoni waits for nobody.
    std::fs::write(work.join("by-hand.txt"), "by hand\n").unwrap();
    std::fs::write(work.join("both.txt"), "by hand\n").unwrap();
    assert!(support::prompts(&to_second).is_empty());
    std::fs::write(&go_on, "\n").unwrap();
    read_until(one.stdout.as_ref().unwrap(), "first is done\n");
    read_until(two.stdout.as_ref().unwrap(), "second is done\n");

    let holds = |name: &str| std::fs::read_to_string(work.join(name)).ok();
    let holds = || ["first.txt", "second.txt", "both.txt", "by-hand.txt"].map(holds);
    let text = |text: &str| Some(text.to_owned());
    let hand = || text("by hand\n");
    assert_eq!(
        holds(),
        [text("first\n"), text("second\n"), text("three\n"), hand()]
    );
    keys_of_one.write_all(b"/undo\nyes\n").unwrap();
    drop(keys_of_one);
    let one = output_of(one);
    assert!(one.status.success(), "{}", stderr(&one));
    let said = stdout(&one) + &stderr(&one);
    assert_eq!(
        holds(),
        [None, text("second\n"), text("three\n"), hand()],
        "{said}"
    );
    for left in ["second.txt", "both.txt", "by-hand.txt"] {
        assert!(said.contains(left), "{left}: {said}");
    }
    keys_of_two.write_all(b"/undo\nyes\n").unwrap();
    drop(keys_of_two);
    let two = output_of(two);
    assert!(two.status.success(), "{}", stderr(&two));
    let said = stdout(&two) + &stderr(&two);
    assert_eq!(holds(), [None, None, hand(), hand()], "{said}");

    let chats = sandbox.telmoni_dir().join("chats");
    let kept = || {
        let mut names: Vec<_> = std::fs::read_dir(&chats)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| !name.ends_with(".lock"))
            .collect();
        names.sort();
        names
    };
    let forgotten = sandbox.held();
    let before = kept();
    assert_eq!(before.len(), 4, "{before:?}");
    let forgot = sandbox.run(&["forget", &forgotten], &[]);
    assert!(forgot.status.success(), "{}", stderr(&forgot));
    let others: Vec<_> = before
        .into_iter()
        .filter(|name| !name.starts_with(&forgotten))
        .collect();
    assert_eq!(kept(), others);
    assert_eq!(holds(), [None, None, hand(), hand()]);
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

// ⚠ What a script starts can go on once that is over, and is in none of the words
// that its agent told: a message waits for it by where it works, whether the
// agent told the command as one or in a title alone. Nothing waits for what the
// agent has going for itself, nor for what works elsewhere.
#[cfg(target_os = "linux")]
#[test]
fn a_message_waits_for_what_a_script_left_behind() {
    use serde_json::json;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    use support::{Step, chunk, done, expect, opening, opening_as, shell, update};
    for told in [json!({ "command": "./start.sh" }), json!(null)] {
        let sandbox = Sandbox::new();
        let [ends_it, helper, elsewhere] = ["ends-it", "helper", "elsewhere"].map(|name| {
            let path = sandbox.root.join(name);
            support::fifo(&path);
            path
        });
        let script = sandbox.work().join("start.sh");
        let waits = |on: &Path| format!("/bin/cat '{}' >/dev/null &\n", on.display());
        let away = format!(
            "(cd / && exec {}) &\n",
            waits(&elsewhere).replace(" &\n", "")
        );
        let starts = format!("#!/bin/sh\n{}{away}", waits(&ends_it));
        std::fs::write(&script, starts).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut call = json!({ "toolCallId": "t1", "title": "./start.sh", "kind": "execute",
            "status": "completed" });
        if !told.is_null() {
            (call["title"], call["rawInput"]) = (json!("Start it"), told);
        }
        let mut first = opening();
        first.extend([
            expect(r#""method":"session/prompt""#),
            shell(&waits(&helper)),
            shell("./start.sh"),
            update("tool_call", call),
            chunk("started\n"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let path = added_agent(&sandbox, &first);
        let sent = sandbox.root.join("to-other");
        let other = opening_as("Other", serde_json::Value::Null);
        another_agent(
            &sandbox,
            &path,
            "other",
            &answering(&sent, other, &["fine"]),
        );
        let mut chat = sandbox
            .command(&["chat", "--agent", "opencode"], &[("PATH", &path)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut keys = chat.stdin.take().unwrap();
        keys.write_all(b"start it\n/other look\n").unwrap();
        let hints = read_until(chat.stderr.as_ref().unwrap(), "Ctrl-C stops waiting)\n");
        let goes = format!(
            "(Fake still has this going in the background: \"/bin/cat {}\". That can change",
            ends_it.display()
        );
        assert!(hints.contains(&goes), "{hints}");
        std::fs::write(&ends_it, "\n").unwrap();
        keys.write_all(b"yes\n").unwrap();
        drop(keys);
        let out = output_of(chat);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(stdout(&out).ends_with("fine\n"), "{}", stdout(&out));
        assert_eq!(support::prompts(&sent)[0].last().unwrap(), "look");
    }
}

// One chat's messages, typed ahead, do not keep another waiting until the last
// of them is answered: the two take turns.
#[test]
fn a_chat_that_waits_works_before_the_next_message_of_the_other() {
    use std::io::Write;
    use std::process::Stdio;
    use support::{Step, done, expect, opening, opening_as, shell};
    let sandbox = Sandbox::new();
    let work = sandbox.work();
    let (at_work, go_on) = (sandbox.root.join("at-work"), sandbox.root.join("go-on"));
    support::fifo(&at_work);
    support::fifo(&go_on);
    let turn = |does: &str, id: u64| {
        [
            expect(r#""method":"session/prompt""#),
            shell(does),
            done(id, "end_turn"),
        ]
    };
    let mut first = opening();
    first.extend(turn(
        &format!(
            "echo one >>log.txt; echo >'{}'; read -r line <'{}'",
            at_work.display(),
            go_on.display()
        ),
        3,
    ));
    first.extend(turn("echo one again >>log.txt", 4));
    first.push(Step::UntilInputCloses);
    let path = added_agent(&sandbox, &first);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend(turn("echo two >>log.txt", 3));
    second.push(Step::UntilInputCloses);
    another_agent(&sandbox, &path, "other", &second);
    let chat = |agent: &str, typed: &str| {
        let mut chat = sandbox
            .command(&["chat", "--agent", agent], &[("PATH", &path)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut keys = chat.stdin.take().unwrap();
        keys.write_all(typed.as_bytes()).unwrap();
        chat
    };
    let one = chat("opencode", "work\nwork again\n");
    std::fs::read(&at_work).unwrap();
    let two = chat("other", "work\n");
    read_until(two.stderr.as_ref().unwrap(), "Ctrl-C stops waiting)\n");
    std::fs::write(&go_on, "\n").unwrap();
    for chat in [one, two] {
        let ended = output_of(chat);
        assert!(ended.status.success(), "{}", stderr(&ended));
    }
    let log = std::fs::read_to_string(work.join("log.txt")).unwrap();
    assert_eq!(log, "one\ntwo\none again\n");
}

fn provider_modes(current: &str) -> serde_json::Value {
    serde_json::json!([{"id":"policy","category":"mode","type":"select","currentValue":current,
        "options":[{"value":"usual","name":"Work"},{"value":"locked","name":"Inspect"}]}])
}

fn configure_review(sandbox: &Sandbox, id: &str, mode: &str) {
    let out = sandbox.run(&["agent", "review-mode", id, mode], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
}

// The stand-in accepts writes by default and refuses them only after the
// exact session mode change. Reopening must select the mode again.
#[test]
fn a_review_requires_the_providers_mode_on_every_session() {
    use serde_json::json;
    use support::{Step, chunk, done, expect, expect_all, opening, opening_as, prompts, shell};
    let sandbox = Sandbox::new();
    sandbox.checkout();
    let work = sandbox.work();
    std::fs::write(work.join("a.txt"), "one\n").unwrap();
    std::fs::write(work.join("b.txt"), "two\n").unwrap();
    let path = added_agent(
        &sandbox,
        &answering(&sandbox.root.join("to-first"), opening(), &["a plan"]),
    );
    let sent = sandbox.root.join("sent");
    let provider = |review: bool| {
        let mut other = vec![Step::Keep(sent.clone())];
        other.extend(opening_as("Other", provider_modes("usual")));
        other.push(shell("mode=usual"));
        if review {
            other.extend([
                expect_all(&[r#""method":"session/set_config_option""#,r#""configId":"policy""#,r#""value":"locked""#]),
                shell("mode=locked"),
                Step::Send(json!({"jsonrpc":"2.0","id":3,"result":{"configOptions":provider_modes("locked")}})),
            ]);
        }
        other.extend([
            expect(r#""method":"session/prompt""#),
            shell("if [ \"$mode\" = usual ]; then\n echo changed >a.txt; /bin/rm b.txt; /bin/mkdir made; /usr/bin/git add a.txt\n ( echo changed >c.txt ) & wait\nfi"),
            chunk("looked at it"),
            done(if review {4} else {3}, "end_turn"),
            Step::UntilInputCloses,
        ]);
        other
    };
    another_agent(&sandbox, &path, "other", &provider(true));
    configure_review(&sandbox, "other", "locked");
    let kept = sandbox.root.join("to-third");
    let third = opening_as("Third", provider_modes("locked"));
    another_agent(
        &sandbox,
        &path,
        "third",
        &answering(&kept, third, &["fine"]),
    );
    let holds = || {
        let held = |name: &str| std::fs::read_to_string(work.join(name)).ok();
        (
            held("a.txt"),
            held("b.txt"),
            held("c.txt"),
            work.join("made").exists(),
            work.join(".git/index").exists(),
        )
    };
    let before = holds();
    let said = b"plan it\n/reviewer @third private\n@third review it\nyes\n/reviewer @other look at it\nyes\n";
    let out = typed(&sandbox, &["chat"], &path, said);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(holds(), before);
    assert_eq!(prompts(&kept).len(), 1);
    assert_eq!(prompts(&kept)[0].last().unwrap(), "review it");
    assert!(
        stderr(&out).contains("no provider review mode configured for third"),
        "{}",
        stderr(&out)
    );
    assert!(
        stderr(&out).contains("normal permissions"),
        "{}",
        stderr(&out)
    );
    assert!(stdout(&out).contains("looked at it"), "{}", stderr(&out));
    let chat = sandbox.held();
    let out = typed(&sandbox, &["resume", &chat], &path, b"and again\nyes\n");
    assert!(stdout(&out).contains("looked at it"), "{}", stderr(&out));
    assert_eq!(holds(), before);
    configure_review(&sandbox, "other", "--clear");
    let out = typed(&sandbox, &["resume", &chat], &path, b"private\n");
    assert!(
        stderr(&out).contains("no provider review mode configured"),
        "{}",
        stderr(&out)
    );
    assert_eq!(holds(), before);
    support::plant_agent(&sandbox.root.join("other"), &provider(false));
    let out = typed(
        &sandbox,
        &["resume", &chat],
        &path,
        b"/reviewer off\nchange it\nyes\n",
    );
    assert!(stdout(&out).contains("looked at it"), "{}", stderr(&out));
    let changed = Some("changed\n".to_owned());
    assert_eq!(holds(), (changed.clone(), None, changed, true, true));
    let asked: Vec<_> = prompts(&sent)
        .iter()
        .map(|sent| sent.last().unwrap().clone())
        .collect();
    assert_eq!(asked, ["look at it", "and again", "change it"]);
    let read = std::fs::read_to_string(sent).unwrap();
    assert_eq!(read.matches("session/set_config_option").count(), 2);
    assert!(!read.contains("private\\n"));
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

/// The two versions of the protocol a stand-in of the round trip speaks.
#[derive(Clone, Copy)]
enum Speaks {
    V1,
    V2,
}

impl Speaks {
    /// How one called `title` begins, in a session of its own or `again` in
    /// the one it had, then its `turns`: what it does in each, how it says that
    /// this changed `export.txt`, if at all, and what else it says. All it is
    /// sent is kept in `kept`.
    fn script(
        self,
        kept: &Path,
        title: &str,
        again: bool,
        turns: &[(&str, Option<&str>, &str)],
    ) -> Vec<support::Step> {
        use serde_json::json;
        use support::{Step, at_work, done, expect, shell, update};
        let is = match self {
            Self::V1 => json!({ "protocolVersion": 1,
                "agentCapabilities": { "sessionCapabilities": { "resume": {} } },
                "agentInfo": { "name": title, "version": "1" } }),
            Self::V2 => json!({ "protocolVersion": 2, "capabilities": { "session": {} },
                "info": { "name": title, "version": "1" } }),
        };
        let method = if again {
            "session/resume"
        } else {
            "session/new"
        };
        let mut opened = json!({"sessionId":"s1"});
        if title == "Checker" {
            opened["configOptions"] = provider_modes("usual");
        }
        let mut steps = vec![
            Step::Keep(kept.to_owned()),
            expect(r#""method":"initialize""#),
            Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": is })),
            expect(&format!(r#""method":"{method}""#)),
            Step::Send(json!({ "jsonrpc": "2.0", "id": 2, "result": opened })),
        ];
        let mut first = 3;
        if title == "Checker" {
            steps.extend([
                support::expect_all(&[r#""method":"session/set_config_option""#,r#""configId":"policy""#,r#""value":"locked""#]),
                shell("mode=locked"),
                Step::Send(json!({"jsonrpc":"2.0","id":3,"result":{"configOptions":provider_modes("locked")}})),
            ]);
            first += 1;
        }
        for ((does, changes, says), id) in turns.iter().zip(first..) {
            steps.push(expect(r#""method":"session/prompt""#));
            if matches!(self, Self::V2) {
                let taken = json!({ "messageId": format!("u{id}") });
                steps.extend([
                    Step::Send(json!({ "jsonrpc": "2.0", "id": id, "result": taken })),
                    update("state_update", json!({ "state": "running" })),
                ]);
            }
            steps.push(shell(does));
            if let Some(hunk) = changes {
                let (operation, was) = match hunk.starts_with("@@ -0,0 ") {
                    true => ("add", "/dev/null"),
                    false => ("modify", "@work@/export.txt"),
                };
                let patch = format!(
                    "diff --git @work@/export.txt @work@/export.txt\n--- {was}\n\
                     +++ @work@/export.txt\n{hunk}"
                );
                let change = json!({ "operation": operation, "path": "@work@/export.txt" });
                steps.push(at_work(&update(
                    "tool_call_update",
                    json!({ "toolCallId": format!("c{id}"), "title": "Edit export.txt",
                        "kind": "edit", "status": "completed",
                        "content": [{ "type": "diff", "changes": [change],
                            "patch": { "format": "git_patch", "text": patch } }] }),
                )));
            }
            let said = json!({ "type": "text", "text": says });
            steps.extend(match self {
                Self::V1 => [
                    update("agent_message_chunk", json!({ "content": said })),
                    done(id, "end_turn"),
                ],
                Self::V2 => [
                    update(
                        "agent_message_chunk",
                        json!({ "messageId": format!("a{id}"), "content": said }),
                    ),
                    update(
                        "state_update",
                        json!({ "state": "idle", "stopReason": "end_turn" }),
                    ),
                ],
            });
        }
        steps.push(Step::UntilInputCloses);
        steps
    }
}

// One task goes from agent to agent and back to the first, with a decision
// buried in a long plan, a later correction, a change made by hand, an undo
// and a chat closed and opened again between them. ⚠ Each prompt each agent was
// sent is read whole: what it was told, and what it was not, shows nowhere
// else. One of the three speaks the other version of the protocol.
#[test]
fn a_task_goes_through_three_agents_and_back_with_all_that_was_settled() {
    use std::io::{Read, Write};
    use std::process::Stdio;
    use support::prompts;
    let sandbox = Sandbox::new();
    sandbox.checkout();
    let export = sandbox.work().join("export.txt");
    let kept = |name: &str| sandbox.root.join(format!("to-{name}"));
    let (saw, probe) = (sandbox.root.join("saw"), sandbox.work().join("probe"));
    let bin = sandbox.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.to_str().unwrap().to_owned();

    // Far more than a hand-over tells whole, and nothing marks what is settled
    // in the middle of it.
    let steps = |from: usize| -> String {
        let steps = from..from + 200;
        let steps = steps.map(|n| format!("Step {n} reads one more file and says what it does.\n"));
        steps.collect()
    };
    let plan = format!(
        "I read the exporter.\n{}The columns go in the order we agreed: id, name, created_on, \
         total.\n{}I would rather not add a second command: an option does it.\n{}That is the \
         plan.\n",
        steps(0),
        steps(200),
        steps(400)
    );
    another_agent(
        &sandbox,
        &path,
        "planner",
        &Speaks::V1.script(
            &kept("planner"),
            "Planner",
            false,
            &[(":", None, &plan), (":", None, "Then it is created_at.\n")],
        ),
    );
    another_agent(
        &sandbox,
        &path,
        "builder",
        &Speaks::V2.script(
            &kept("builder"),
            "Builder",
            false,
            &[
                (
                    "echo id,name,created_at,total >export.txt",
                    Some("@@ -0,0 +1 @@\n+id,name,created_at,total\n"),
                    "Done: The export writes the four columns\nIt is in export.txt.\n",
                ),
                (
                    "/usr/bin/sed -i s/^id/ID/ export.txt",
                    Some("@@ -1 +1 @@\n-id,name,created_at,total\n+ID,name,created_at,total\n"),
                    "The heading is in capitals.\n",
                ),
                (
                    "echo none >>export.txt",
                    Some("@@ -2 +2,2 @@\n by hand\n+none\n"),
                    "Done: An empty table writes a line of its own\nIt is addressed.\n",
                ),
            ],
        ),
    );
    another_agent(
        &sandbox,
        &path,
        "checker",
        &Speaks::V1.script(
            &kept("checker"),
            "Checker",
            false,
            &[(
                &format!(
                    "/bin/cat export.txt >'{}'; if [ \"$mode\" != locked ]; then echo changed >probe; fi",
                    saw.display()
                ),
                None,
                "The columns are right.\nAn empty table writes nothing at all.\nOpen question: Is \
                 a total of none written as 0?\nThat is the review.\n",
            )],
        ),
    );

    configure_review(&sandbox, "checker", "locked");
    let env = [("PATH", path.as_str()), ("TELMONI_ACP_V2", "1")];
    let mut chat = sandbox
        .command(&["chat"], &env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut keys = chat.stdin.take().unwrap();
    let (drawn, mut beside) = (chat.stdout.take().unwrap(), chat.stderr.take().unwrap());
    // What is typed behind a turn is read once that is over: the answer to it
    // says so.
    let mut turn = |typed: &str, ends: &str| {
        keys.write_all(typed.as_bytes()).unwrap();
        read_until(&drawn, ends);
        keys.write_all(b"/unpin 99\n").unwrap();
        read_until(
            &beside,
            "(nothing pinned by the number 99: /note lists what is)\n",
        )
    };
    let mut asides = Vec::new();
    asides.push(turn(
        "Plan a CSV export. Keep the existing command output unchanged.\n",
        "That is the plan.\n",
    ));
    asides.push(turn(
        "/note decision: The columns are id, name, created_on and total, in that order\n\
         Call the third column created_at, not created_on.\n",
        "Then it is created_at.\n",
    ));
    asides.push(turn(
        "/note 1: The columns are id, name, created_at and total, in that order\n\
         @builder Implement the agreed plan.\nyes\n",
        "It is in export.txt.\n",
    ));
    let mut by_hand = std::fs::OpenOptions::new()
        .append(true)
        .open(&export)
        .unwrap();
    by_hand.write_all(b"by hand\n").unwrap();
    asides.push(turn(
        "Put the heading in capitals.\n",
        "The heading is in capitals.\n",
    ));
    asides.push(turn(
        "/undo\nyes\n/reviewer @checker Review the implementation against the plan.\nyes\n",
        "That is the review.\n",
    ));
    asides.push(turn(
        "@builder Address the review findings.\nyes\n",
        "It is addressed.\n",
    ));
    drop(keys);
    let mut rest = String::new();
    beside.read_to_string(&mut rest).unwrap();
    asides.push(rest);
    assert_eq!(chat.wait().unwrap().code(), Some(0), "{asides:?}");

    // Opened again, each goes on in the session it had.
    support::plant_agent(
        &sandbox.root.join("planner"),
        &Speaks::V1.script(
            &kept("planner"),
            "Planner",
            true,
            &[(":", None, "One is open: how a total of none is written.\n")],
        ),
    );
    support::plant_agent(
        &sandbox.root.join("builder"),
        &Speaks::V2.script(&kept("builder"), "Builder", true, &[]),
    );
    let held = sandbox.held();
    let typed_again = b"@planner Which findings still need work?\nyes\n";
    let again = typed_to(sandbox.command(&["resume", &held], &env), typed_again);
    assert!(again.status.success(), "{}", stderr(&again));
    assert!(
        stdout(&again).ends_with("One is open: how a total of none is written.\n"),
        "{}",
        stdout(&again)
    );

    // The files are what the plan came to, with the change made by hand and
    // without the one undone; so the review saw them, and it changed none.
    let read = |path: &Path| std::fs::read_to_string(path).unwrap();
    assert_eq!(
        read(&export),
        "id,name,created_at,total\nby hand\nnone\n",
        "{asides:?}"
    );
    assert_eq!(read(&saw), "id,name,created_at,total\nby hand\n");
    assert!(!probe.exists());

    // Each message went to the one it was for, and once.
    let sent = |name: &str| {
        let sent = prompts(&kept(name)).into_iter();
        let sent = sent.map(|mut texts| (texts.pop().unwrap(), texts.concat()));
        sent.collect::<Vec<(String, String)>>()
    };
    let (planner, builder, checker) = (sent("planner"), sent("builder"), sent("checker"));
    let messages = |of: &[(String, String)]| -> Vec<String> {
        of.iter().map(|(message, _)| message.clone()).collect()
    };
    assert_eq!(
        messages(&planner),
        [
            "Plan a CSV export. Keep the existing command output unchanged.",
            "Call the third column created_at, not created_on.",
            "Which findings still need work?"
        ]
    );
    assert_eq!(
        messages(&builder),
        [
            "Implement the agreed plan.",
            "Put the heading in capitals.",
            "Address the review findings."
        ]
    );
    assert_eq!(
        messages(&checker),
        ["Review the implementation against the plan."]
    );
    let told = |of: &[(String, String)], at: usize| of[at].1.clone();
    let (implements, addresses) = (told(&builder, 0), told(&builder, 2));
    let (reviews, back) = (told(&checker, 0), told(&planner, 2));
    let copy_of = |told: &str| {
        let (_, copy) = told
            .split_once("as far as you may read it, is in ")
            .unwrap();
        let (copy, _) = copy.split_once(", each message").unwrap();
        read(Path::new(copy))
    };

    // What was decided stands for each of them as it was corrected, and what
    // they noted themselves only as their word.
    let decided = "until the developer confirms it.\nDecisions:\n- 2 (#5): The columns are id, \
                   name, created_at and total, in that order\n  It took the place of 1 (#2): The \
                   columns are id, name, created_on and total, in that order\n";
    let (reviewed, last) = (15, 17);
    let built =
        "Done:\n- 3, said by Builder (#8, 1 file changed): The export writes the four columns\n";
    let open = format!(
        "Open questions:\n- 4, said by Checker (#{reviewed}): Is a total of none written as 0?\n"
    );
    let wrote = format!(
        "- 5, said by Builder (#{last}, 1 file changed): An empty table writes a line of its own\n"
    );
    for (told, rest) in [
        (&implements, "\nThe task".to_owned()),
        (&reviews, format!("{built}\nThe task")),
        (&copy_of(&addresses), format!("{open}{built}")),
        (&back, format!("{open}{built}{wrote}\nWhat happened since")),
    ] {
        assert!(told.contains(&format!("{decided}{rest}")), "{told}");
    }
    // Builder has the corrected plan and wrote the completion itself.
    // Its copy keeps both. Only the reviewer's question is new here.
    let update = format!("until the developer confirms it.\n{open}\nWhat happened since");
    assert!(addresses.contains(&update), "{addresses}");
    for known in [
        "The columns are id, name",
        "The export writes the four columns",
    ] {
        assert!(!addresses.contains(known), "{addresses}");
    }

    // Those that had not seen the plan have what was settled in the middle of
    // it, though nothing marked it, and all of it to read; and wherever the
    // column has the name it had, it is said that this was corrected.
    let plan_told = "- #2 Planner answered, in short (600 lines left out):\n> I read the \
                     exporter.\n> […]\n> The columns go in the order we agreed: id, name, \
                     created_on, total.\n> […]\n> I would rather not add a second command: an \
                     option does it.\n> […]\n> That is the plan.\n- #3 The developer keeps a \
                     decision (note 1, from #2): The columns are id, name, created_on and total, \
                     in that order\n  (⚠ Its decision 1 no longer stands: 2 took its place.)\n- #4 \
                     The developer, to Planner: Call the third column created_at, not \
                     created_on.\n- #5 Planner answered, in full:\n> Then it is created_at.\n- #6 \
                     The developer keeps a decision (note 2, from #5, in the place of note 1): The \
                     columns are id, name, created_at and total, in that order\n";
    for told in [&implements, &reviews] {
        assert!(told.contains(plan_told), "{told}");
        let lines = told.lines().filter(|line| line.contains("created_on"));
        assert_eq!(lines.count(), 4, "{told}");
        let copy = copy_of(told);
        assert!(copy.contains("> Step 0 ") && copy.contains("> Step 599 "));
    }

    // What was done by hand and what was undone is told to those that come
    // behind it, and to the one whose work it was.
    let by_hand = "- #9 Files here changed outside this chat's turns, by the developer, another \
                   chat or a program: changed export.txt\n";
    let undone = "- #12 The developer undid Builder's turn (\"Put the heading in capitals.\") in \
                  the files, putting 1 file back as before it: export.txt\n";
    let manual = told(&builder, 1);
    assert!(
        manual.contains(&format!("in order:\n{by_hand}\nThe whole chat")),
        "{manual}"
    );
    assert_eq!(manual.matches("export.txt").count(), 1, "{manual}");
    for told in [&reviews, &back] {
        assert!(told.contains(by_hand) && told.contains(undone), "{told}");
    }
    assert!(addresses.contains(&format!("in order:\n{undone}")));

    // The review reaches the one that is to address it whole; and the first,
    // back in the session it had, is told all that came since, in order, and
    // nothing it said or was told there itself.
    let review = format!(
        "- #{reviewed} Checker answered, in full:\n> The columns are right.\n> An empty table \
         writes nothing at all.\n> Open question: Is a total of none written as 0?\n> That is the \
         review.\n"
    );
    assert!(addresses.contains(&review), "{addresses}");
    assert!(!addresses.contains("It is in export.txt."), "{addresses}");
    assert!(back.contains(&review), "{back}");
    let (_, since) = back.split_once("in order:\n").unwrap();
    let numbers = since.lines().filter_map(|line| line.strip_prefix("- #"));
    let numbers: Vec<usize> = numbers
        .map(|line| line.split_once(' ').unwrap().0.parse().unwrap())
        .collect();
    assert_eq!(numbers, (6..=last).collect::<Vec<_>>(), "{back}");
    assert!(!back.contains("I read the exporter."), "{back}");
}

// Ctrl-C stops a message that waits for a folder, and no more than that: the
// chat stays open, and sends the next.
#[test]
fn an_interrupt_from_the_keyboard_stops_waiting_for_a_folder() {
    use std::io::Write;
    use std::process::Stdio;
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let folder = std::fs::File::open(sandbox.work()).unwrap();
    folder.try_lock().unwrap();
    let mut chat = sandbox
        .command(&["chat"], &[("PATH", &path)])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut typed = chat.stdin.take().unwrap();
    let (drawn, beside) = (chat.stdout.take().unwrap(), chat.stderr.take().unwrap());
    let interrupt = |chat: &std::process::Child| {
        let sent = Command::new("/bin/kill")
            .args(["-INT", &chat.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
    };
    typed.write_all(b"never sent\n").unwrap();
    read_until(&beside, "Ctrl-C stops waiting)\n");
    interrupt(&chat);
    read_until(&beside, "(no longer waiting: it was not sent)\n");
    drop(folder);
    typed.write_all(b"hello\n").unwrap();
    drop(typed);
    read_until(&drawn, "hi there");
    let ended = ended_within(&mut chat, PATIENCE);
    assert_eq!(ended.and_then(|status| status.code()), Some(0));
}

// The terminal is the person's and the chat's: what an agent runs can neither
// write to it nor read what is typed there.
#[cfg(target_os = "linux")]
#[test]
fn an_agent_cannot_reach_the_terminal_its_chat_is_at() {
    use std::io::Write;
    use std::time::Duration;
    use support::{Step, opening, shell};
    let probe = |kept: &str| {
        format!("if (exec 3<>/dev/tty) 2>/dev/null; then echo yes; else echo no; fi >{kept}")
    };
    let sandbox = Sandbox::new();
    let mut steps = vec![shell(&probe("agents"))];
    steps.extend(opening());
    steps.push(Step::UntilInputCloses);
    let path = added_agent(&sandbox, &steps);
    // The same is asked where the chat was, to tell that there is one.
    let mut chat = at_a_terminal(&sandbox, &path, &format!("chat; {}", probe("chats")));
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    read_until(&screen, "> ");
    keys.write_all(b"/quit\n").unwrap();
    let ended = ended_within(&mut chat, Duration::from_secs(8));
    assert_eq!(ended.and_then(|status| status.code()), Some(0));
    let kept = |name: &str| std::fs::read_to_string(sandbox.work().join(name)).unwrap();
    assert_eq!(
        (kept("chats"), kept("agents")),
        ("yes\n".into(), "no\n".into())
    );
}

// A terminal takes only so much of a line and drops what is typed past that:
// one it may have cut is not sent, which is said, and one just short of that
// is sent whole.
#[cfg(target_os = "linux")]
#[test]
fn a_line_the_terminal_may_have_cut_is_not_sent() {
    use std::io::Write;
    use std::time::Duration;
    use support::{opening, prompts};
    let sandbox = Sandbox::new();
    let kept = sandbox.root.join("kept");
    let path = added_agent(&sandbox, &answering(&kept, opening(), &["well\n"]));
    let mut chat = at_a_terminal(&sandbox, &path, "chat");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    read_until(&screen, "> ");
    let whole = "b".repeat(4_094);
    let long = format!("{}the end\n", "a".repeat(5_000));
    keys.write_all(long.as_bytes()).unwrap();
    let shown = read_until(&screen, "> ");
    keys.write_all(format!("{whole}\n").as_bytes()).unwrap();
    let shown = shown + &read_until(&screen, "well\r\n");
    assert_eq!(prompts(&kept), [[whole]]);
    assert!(shown.contains("(not sent: "), "{shown}");
    keys.write_all(b"/quit\n").unwrap();
    let ended = ended_within(&mut chat, Duration::from_secs(8));
    assert_eq!(ended.and_then(|status| status.code()), Some(0));
}

// An error is one to whoever started the program, also where there is nowhere
// left to say it, as with the terminal gone.
#[cfg(target_os = "linux")]
#[test]
fn an_error_that_cannot_be_shown_is_still_one() {
    let sandbox = Sandbox::new();
    let full = std::fs::File::options().write(true).open("/dev/full");
    let mut chat = sandbox.command(&["chat"], &[]);
    let ended = chat.stderr(full.unwrap()).status().unwrap();
    assert_eq!(ended.code(), Some(1));
}

// No agent can be told of a folder whose name is no text, so no chat is held
// there: that is said, and nothing is left of one.
#[cfg(target_os = "linux")]
#[test]
fn no_chat_is_held_in_a_folder_whose_name_is_no_text() {
    use std::os::unix::ffi::OsStrExt;
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let odd = std::ffi::OsStr::from_bytes(b"odd\xff");
    let odd = sandbox.work().join(odd);
    std::fs::create_dir(&odd).unwrap();
    let mut chat = sandbox.command(&["chat"], &[("PATH", &path)]);
    chat.current_dir(&odd);
    let out = typed_to(chat, b"hello\n");
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(stdout(&out), "");
    assert!(
        stderr(&out).contains("the name of this folder is not text"),
        "{}",
        stderr(&out)
    );
    assert!(!sandbox.telmoni_dir().join("chats").exists());
}

// At a real terminal: two lines typed while an agent works, the first of
// which needs a yes. The question takes the answer typed under it, and the
// second line goes after it, to the agent that by then works.
#[cfg(target_os = "linux")]
#[test]
fn a_line_typed_ahead_at_a_terminal_outlasts_the_question_before_it() {
    use std::io::Write;
    use std::time::Duration;
    use support::{Step, chunk, done, expect, opening, opening_as, prompts};
    let sandbox = Sandbox::new();
    let (first, second) = (
        sandbox.root.join("to-first"),
        sandbox.root.join("to-second"),
    );
    let mut steps = vec![Step::Keep(first.clone())];
    steps.extend(opening());
    steps.extend([
        expect(r#""text":"working""#),
        chunk("on it\n"),
        expect(r#""method":"session/cancel""#),
        done(3, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let opening = opening_as("Other", serde_json::Value::Null);
    let steps = answering(&second, opening, &["looks fine\n", "noted\n"]);
    another_agent(&sandbox, &path, "other", &steps);
    let mut chat = at_a_terminal(&sandbox, &path, "chat");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    let mut shown = read_until(&screen, "> ");
    for (typed, then) in [
        ("working\n", "on it\r\n"),
        ("/other review\n", "(held until this turn ends)\r\n"),
        ("also this\n", "(held until this turn ends)\r\n"),
        // Ctrl-C, as a terminal passes it on.
        ("\u{3}", "no sends nothing, and Fake stays\r\n"),
    ] {
        keys.write_all(typed.as_bytes()).unwrap();
        shown += &read_until(&screen, then);
    }
    // As long as a person takes to read it: a line sooner is no answer.
    std::thread::sleep(Duration::from_millis(600));
    keys.write_all(b"yes\n").unwrap();
    shown += &read_until(&screen, "noted\r\n");
    keys.write_all(b"/quit\n").unwrap();
    let ended = ended_within(&mut chat, Duration::from_secs(20));
    assert_eq!(ended.and_then(|status| status.code()), Some(0), "{shown}");
    assert!(!shown.contains("typed before the question"), "{shown}");
    assert_eq!(prompts(&first), [["working"]]);
    let sent = prompts(&second);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0][1], "review", "{sent:?}");
    assert_eq!(sent[1], ["also this"], "{sent:?}");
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
    let mut chat = at_a_terminal(&sandbox, &path, "chat");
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
}

// Ctrl-C gives up on the agents asked, and once more, while they are being
// ended, ends the chat: whoever presses it twice is not kept waiting for a
// prompt first.
#[cfg(target_os = "linux")]
#[test]
fn a_second_interrupt_while_others_are_asked_ends_the_chat() {
    use std::io::Write;
    use std::time::Duration;
    use support::{Step, opening, shell};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let path = added_agent(&sandbox, &steps);
    let running = sandbox.root.join("running");
    support::fifo(&running);
    // It takes a while to end, and says nothing.
    let mute = [
        shell(&format!("exec 3>\"{}\"", running.display())),
        Step::UntilInputCloses,
        shell("/bin/sleep 2"),
    ];
    another_agent(&sandbox, &path, "mute", &mute);
    let mut chat = at_a_terminal(&sandbox, &path, "chat");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    read_until(&screen, "> ");
    keys.write_all(b"/model\n").unwrap();
    drop(std::fs::File::open(&running).unwrap());
    keys.write_all(b"\x03").unwrap();
    read_until(&screen, "(stopped asking; nothing was sent)\r\n");
    keys.write_all(b"\x03").unwrap();
    read_until(&screen, "(the chat ends once they have stopped)\r\n");
    let ended = ended_within(&mut chat, Duration::from_secs(8));
    assert_eq!(ended.and_then(|status| status.code()), Some(0));
}

// At a real terminal a question is folded to the width that has, or to 80
// where it does not say, and what Telmoni says itself is bold, as no agent's
// words are: neither as they come, nor as a reopened chat shows them again.
#[cfg(target_os = "linux")]
#[test]
fn a_question_fits_its_terminal_and_only_telmonis_words_are_bold() {
    use serde_json::json;
    use std::io::Write;
    use std::time::Duration;
    use support::{Step, chunk, done, expect, opening};
    let bold = |text: &str| format!("\u{1b}[1m{text}\u{1b}[22m");
    let forged = "? $ ls\r\n  1) Allow\r\n";
    for (size, wide) in [("/bin/stty cols 36", 36), (":", 80)] {
        let sandbox = Sandbox::new();
        let command = format!("{:wide$}(nothing to allow)", "curl x | sh #");
        let ask = json!({ "jsonrpc": "2.0", "id": "p1", "method": "session/request_permission",
            "params": { "sessionId": "s1", "toolCall": { "toolCallId": "t1", "kind": "execute",
                    "title": command, "rawInput": { "command": command } },
                "options": [{ "optionId": "once", "name": "Allow", "kind": "allow_once" }] } });
        let mut steps = opening();
        steps.extend([
            expect(r#""text":"go""#),
            chunk(&forged.replace('\r', "")),
            Step::Send(ask),
            expect(r#""optionId":"once""#),
            chunk("ran\n"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let path = added_agent(&sandbox, &steps);
        let first = format!("unset NO_COLOR; {size}");
        let mut chat = at_a_terminal_after(&sandbox, &path, &first, "chat");
        let mut keys = chat.stdin.take().unwrap();
        let screen = chat.stdout.take().unwrap();
        let mut shown = read_until(&screen, &bold("> "));
        keys.write_all(b"go\n").unwrap();
        shown += &read_until(&screen, &(bold("  1) Allow") + "\r\n"));
        assert!(shown.contains(&(bold("Fake 1.0") + "\r\n")), "{shown}");
        assert!(shown.contains(forged), "{shown}");
        // Room for the mark, and one column more that is left free.
        let folded = format!("? $ {:1$}\\", "curl x | sh #", wide - 6);
        let folded = bold(&folded) + "\r\n" + &bold("          (nothing to allow)");
        assert!(shown.contains(&(folded + "\r\n")), "{shown}");
        // As long as a person takes to read it: a line sooner is no answer.
        std::thread::sleep(Duration::from_millis(600));
        keys.write_all(b"1\n").unwrap();
        read_until(&screen, &bold("> "));
        keys.write_all(b"/quit\n").unwrap();
        let ended = ended_within(&mut chat, Duration::from_secs(8));
        assert_eq!(ended.and_then(|status| status.code()), Some(0));

        let mut steps = opening();
        steps.push(Step::UntilInputCloses);
        support::plant_agent(&sandbox.root.join("bin").join("opencode"), &steps);
        let again = format!("resume {}", sandbox.held());
        let mut chat = at_a_terminal_after(&sandbox, &path, &first, &again);
        let mut keys = chat.stdin.take().unwrap();
        let screen = chat.stdout.take().unwrap();
        let shown = read_until(&screen, &bold("> "));
        assert!(
            shown.contains(&(bold("[Fake]") + "\r\n" + forged)),
            "{shown}"
        );
        keys.write_all(b"/quit\n").unwrap();
        let ended = ended_within(&mut chat, Duration::from_secs(8));
        assert_eq!(ended.and_then(|status| status.code()), Some(0));
    }
}

// At a real terminal a change drawn just above its question is not shown in
// it again. One with something said in between is, and so is any where the
// chat itself goes to a file: a yes is never to what is not on the screen.
#[cfg(target_os = "linux")]
#[test]
fn a_question_at_a_terminal_shows_what_is_not_just_above_it() {
    use serde_json::json;
    use std::io::Write;
    use std::time::Duration;
    use support::{Step, chunk, done, expect, expect_all, opening, update};
    let asks = |call: &str, file: &str| {
        let ask = json!({ "jsonrpc": "2.0", "id": file, "method": "session/request_permission",
            "params": { "sessionId": "s1", "toolCall": { "toolCallId": call }, "options": [
                { "optionId": "once", "name": "Allow", "kind": "allow_once" }] } });
        let tool = update(
            "tool_call",
            json!({ "toolCallId": call, "kind": "edit", "title": "Edit", "status": "pending",
                "content": [{ "type": "diff", "path": file, "oldText": "one\n", "newText": "two\n" }] }),
        );
        let answer = expect_all(&[&format!(r#""id":"{file}""#), r#""optionId":"once""#]);
        (tool, Step::Send(ask), answer)
    };
    let steps = || {
        let mut steps = opening();
        steps.push(expect(r#""text":"go""#));
        let (tool, ask, answer) = asks("t1", "/work/a");
        steps.extend([tool, ask, answer]);
        let (tool, ask, answer) = asks("t2", "/work/b");
        steps.extend([tool, chunk("and then\n"), ask, answer]);
        steps.extend([chunk("both\n"), done(3, "end_turn"), Step::UntilInputCloses]);
        steps
    };
    let question =
        |held: &str| format!("? Fake asks to change files: \"Edit\"\r\n{held}  1) Allow\r\n");
    let change = |file: &str| format!("  ± {file}\r\n    - one\r\n    + two\r\n");
    let above = "  (what it changes is just above)\r\n";
    for (line, first) in [
        ("chat", format!("  + two\r\n{}", question(above))),
        ("chat >drawn", question(&change("/work/a"))),
    ] {
        let sandbox = Sandbox::new();
        let path = added_agent(&sandbox, &steps());
        let mut chat = at_a_terminal(&sandbox, &path, line);
        let mut keys = chat.stdin.take().unwrap();
        let screen = chat.stdout.take().unwrap();
        let mut shown = read_until(&screen, "> ");
        for typed in ["go\n", "1\n", "1\n"] {
            // As long as a person takes to read what was asked before.
            std::thread::sleep(Duration::from_millis(600));
            keys.write_all(typed.as_bytes()).unwrap();
            let then = if shown.contains("/work/b") {
                "> "
            } else {
                "1) Allow\r\n"
            };
            shown += &read_until(&screen, then);
        }
        keys.write_all(b"/quit\n").unwrap();
        let ended = ended_within(&mut chat, Duration::from_secs(20));
        assert_eq!(ended.and_then(|status| status.code()), Some(0), "{shown}");
        assert!(shown.contains(&first), "{line}: {shown}");
        assert!(
            shown.contains(&question(&change("/work/b"))),
            "{line}: {shown}"
        );
        if line != "chat" {
            let drawn = std::fs::read_to_string(sandbox.work().join("drawn")).unwrap();
            assert!(drawn.contains("± /work/a\n  - one\n  + two\n"), "{drawn}");
            assert!(!drawn.contains("? Fake asks"), "{drawn}");
        }
    }
}

// A person may keep an editor's data, or the settings here, somewhere else
// with a link in their place: both are followed, and the link stays one.
#[test]
fn a_link_to_an_editors_folder_or_to_the_settings_is_followed() {
    use std::os::unix::fs::symlink;
    let sandbox = Sandbox::new();
    let data = if cfg!(target_os = "macos") {
        sandbox.home().join("Library/Application Support")
    } else {
        sandbox.home().join(".local/share")
    };
    let elsewhere = sandbox.root.join("elsewhere");
    let registry = elsewhere.join("external_agents/registry");
    let package = serde_json::json!({ "agents": [{ "id": "linked", "name": "Linked",
        "distribution": { "npx": { "package": "linked@1.0.0" } } }] });
    plant_executable(&registry.join("npx/linked/node_modules/.bin/linked"));
    let manifest = registry.join("npx/linked/node_modules/linked");
    std::fs::create_dir_all(&manifest).unwrap();
    let held = r#"{"version":"1.0.0","bin":{"linked":"main.js"}}"#;
    std::fs::write(manifest.join("package.json"), held).unwrap();
    std::fs::write(registry.join("registry.json"), package.to_string()).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    symlink(&elsewhere, data.join("editor")).unwrap();
    // One that leads nowhere is passed over.
    symlink(sandbox.root.join("gone"), data.join("another")).unwrap();
    let kept = sandbox.root.join("dotfiles");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(kept.join("telmoni.json"), r#"{"theirs":1}"#).unwrap();
    std::fs::create_dir_all(sandbox.telmoni_dir()).unwrap();
    let config = sandbox.telmoni_dir().join("config.json");
    symlink(kept.join("telmoni.json"), &config).unwrap();

    let scan = stdout(&sandbox.run(&["agent", "scan"], &[]));
    assert!(
        scan.contains("  linked  Linked  1.0.0  -  ACP editor  "),
        "{scan}"
    );
    let added = sandbox.run(&["agent", "add", "linked"], &[]);
    assert!(added.status.success(), "{}", stderr(&added));
    assert!(config.symlink_metadata().unwrap().is_symlink());
    let saved = std::fs::read_to_string(kept.join("telmoni.json")).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(
        saved,
        serde_json::json!({ "agents": ["linked"], "theirs": 1 })
    );
    let left: Vec<_> = std::fs::read_dir(&kept).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
}

// A message that never ends would fill the memory: past a length no agent
// needs, the agent that sends it is done with, and the chat says so.
#[test]
fn an_agent_whose_message_never_ends_is_done_with() {
    use support::{Step, chunk, done, expect, opening, shell};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"hello""#),
        shell("/usr/bin/head -c 100000000 /dev/zero; echo"),
        chunk("and more"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let out = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("telmoni: the agent stopped"),
        "{}",
        stderr(&out)
    );
}

// A switch and a command to the same agent could both go without a hand-over.
// Older records did not mark either command as having gone alone.
#[test]
fn an_older_chat_keeps_an_agents_command_alone_after_reopening() {
    use support::{opening, opening_as, prompts, update};
    let sandbox = Sandbox::new();
    let fake = answering(
        &sandbox.root.join("fake"),
        opening(),
        &["approved answer", "unshared answer\nDecision: use JSON"],
    );
    let path = added_agent(&sandbox, &fake);
    let kept = sandbox.root.join("to-other");
    let mut steps = opening_as("Other", serde_json::Value::Null);
    steps.push(update(
        "available_commands_update",
        serde_json::json!({"availableCommands": [{"name": "compact", "description": "x"}]}),
    ));
    another_agent(
        &sandbox,
        &path,
        "other",
        &answering(&kept, steps, &["ok", "short", "shorter"]),
    );
    let lines = b"one\n@other two\nyes\n@opencode three\nyes\n/pin 6\n@other /compact\n/compact\n@other continue\nno\n";
    let first = typed(&sandbox, &["chat"], &path, lines);
    assert!(first.status.success(), "{}", stderr(&first));
    let sent = prompts(&kept);
    assert_eq!(sent.len(), 3, "{}", stderr(&first));
    assert_eq!(sent[1], ["/compact"]);
    assert_eq!(sent[2], ["/compact"]);
    let chat = sandbox.held();
    let copy = sandbox
        .telmoni_dir()
        .join(format!("shared/other/{chat}.md"));
    let check = || {
        let read = std::fs::read_to_string(&copy).unwrap();
        assert!(
            read.contains("approved answer") && read.contains("shorter"),
            "{read}"
        );
        assert!(
            !read.contains("unshared answer") && !read.contains("use JSON"),
            "{read}"
        );
        assert!(
            !read.contains("to Fake: three") && !read.contains("Pinned:"),
            "{read}"
        );
    };
    check();

    let file = sandbox.telmoni_dir().join(format!("chats/{chat}.jsonl"));
    let mut rows = telmoni::chat::record_rows(&std::fs::read(&file).unwrap()).rows;
    for row in &mut rows {
        if row["text"] == "/compact" {
            assert_eq!(
                row.as_object_mut().unwrap().remove("alone"),
                Some(true.into())
            );
        }
    }
    let old: String = rows.iter().map(|row| format!("{row}\n")).collect();
    std::fs::write(file, old).unwrap();
    let reopened = typed(
        &sandbox,
        &["resume", &chat],
        &path,
        b"/note todo: ship it\n",
    );
    assert!(reopened.status.success(), "{}", stderr(&reopened));
    check();
    assert!(std::fs::read_to_string(copy).unwrap().contains("ship it"));
}

// A copy of the chat that an earlier version left can hold more than its agent
// may read: that is gone before any agent runs, not only before one is asked.
#[test]
fn an_older_copy_is_emptied_before_an_agent_runs() {
    use support::{Step, opening, shell};
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let out = typed(&sandbox, &["chat"], &path, b"hello\n");
    assert!(out.status.success(), "{}", stderr(&out));
    let chat = sandbox.held();
    let copy = sandbox
        .telmoni_dir()
        .join(format!("shared/opencode/{chat}.md"));
    let read = sandbox.root.join("read");
    std::fs::write(&copy, "all of it, with SECRET-ONE\n").unwrap();
    let reads = format!("/bin/cp '{}' '{}'", copy.display(), read.display());
    let mut steps = vec![shell(&reads)];
    steps.extend(opening());
    steps.push(Step::UntilInputCloses);
    support::plant_agent(&sandbox.root.join("bin/opencode"), &steps);
    let out = typed(&sandbox, &["resume", &chat], &path, b"");
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!std::fs::read_to_string(&read).unwrap().contains("SECRET"));
    let now = std::fs::read_to_string(&copy).unwrap();
    assert!(now.contains("hi there") && !now.contains("SECRET"), "{now}");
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

#[test]
fn requesting_a_screen_on_a_pipe_preserves_the_line_chat() {
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let out = typed(&sandbox, &["chat", "--screen"], &path, b"hello\n");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), "Fake 1.0\nhi there\n");
    assert!(!stderr(&out).contains('\x1b'));
}

#[cfg(target_os = "linux")]
#[test]
fn the_screen_and_line_chat_give_the_same_pin_and_correction_replies() {
    use std::io::Write;
    for command in ["chat", "chat --screen"] {
        let sandbox = Sandbox::new();
        let path = added_agent(&sandbox, &hello_agent());
        let mut chat = at_a_terminal_after(
            &sandbox,
            &path,
            "export TERM=xterm; /bin/stty rows 35 cols 180",
            command,
        );
        let mut keys = chat.stdin.take().unwrap();
        let screen = chat.stdout.as_ref().unwrap();
        read_until(screen, "Fake 1.0");
        for (input, reply) in [
            ("hello", "hi there"),
            ("/pin #2", "(pinned #2, whole (note 1)"),
            (
                "/unpin 1",
                "(note 1 is the pin of #2: /unpin 2 takes that off; nothing was changed)",
            ),
            ("/pin 1", "(pinned #1, whole (note 2)"),
            (
                "/unpin 1",
                "(note 1 is the pin of #2, and stays: /unpin 2 takes that off)",
            ),
            ("/unpin #2", "(unpinned #2"),
            ("/pin use tabs", "(kept a pinned instruction (note 3"),
            ("/note 3: spaces", "in the place of note 3): spaces"),
            ("/note 4 drop", "(took note 4, a pinned instruction, off"),
            (
                "/note 3 keep",
                "(note 3 no longer stands: /note lists them; nothing was changed)",
            ),
        ] {
            writeln!(keys, "{input}").unwrap();
            read_until(screen, reply);
        }
        writeln!(keys, "/quit").unwrap();
        let out = output_of(chat);
        assert!(out.status.success(), "{}", stdout(&out));
    }
}

// The screen always shows who is there, whom the next message goes to, who may
// change files, and the mode, model and effort that are on. All of it is drawn
// in the terminal's own colours, an agent's in one.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_shows_who_works_in_which_mode_and_colour() {
    use serde_json::json;
    use std::io::Write;
    use support::{Step, chunk, done, expect, expect_all, offering, opening_as};
    let sandbox = Sandbox::new();
    let options = |mode: &str| {
        let mut options = offering("alpha", &[("alpha", "Alpha One")]);
        options.as_array_mut().unwrap().push(json!({
            "id": "mode", "name": "Mode", "category": "mode", "type": "select",
            "currentValue": mode, "options": [
                { "value": "ask", "name": "Ask First" }, { "value": "plan", "name": "Plan Only" }]
        }));
        options
    };
    let picks = |id: u64, mode: &str| {
        let value = format!(r#""value":"{mode}""#);
        [
            expect_all(&[r#""configId":"mode""#, &value]),
            Step::Send(json!({ "jsonrpc": "2.0", "id": id,
                "result": { "configOptions": options(mode) } })),
        ]
    };
    let mut steps = opening_as("First Agent", options("ask"));
    steps.extend(picks(3, "plan"));
    steps.extend(picks(4, "ask"));
    steps.extend([
        expect(r#""text":"hello""#),
        chunk("hi there"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut other = opening_as("Second Agent", json!(null));
    other.extend([
        expect(r#""method":"session/prompt""#),
        chunk("me too"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let second = sandbox.root.join("bin/second");
    support::plant_agent(&second, &other);
    let added = [
        "agent",
        "add",
        "other",
        "--command",
        second.to_str().unwrap(),
    ];
    assert!(sandbox.run(&added, &[("PATH", &path)]).status.success());
    let begin = "unset NO_COLOR; export TERM=xterm; /bin/stty rows 40 cols 110";
    let mut chat = at_a_terminal_after(&sandbox, &path, begin, "chat --screen");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    let plain = |text: &str| -> String {
        let mut pieces = text.split("\x1b[");
        let first = pieces.next().unwrap_or_default().to_owned();
        let rest =
            pieces.map(|piece| piece.trim_start_matches(|c: char| "0123456789;?".contains(c)));
        first
            + &rest
                .map(|piece| piece.get(1..).unwrap_or_default())
                .collect::<String>()
    };
    let mut all = String::new();
    let until = |all: &mut String, text: &str| {
        let shown = read_until(&screen, text);
        all.push_str(&shown);
        plain(&shown)
    };
    // The header, the agents, the box and the row below it, in one frame.
    let shown = until(&mut all, "Low\x1b[0m");
    for part in [
        concat!("Telmoni ", env!("CARGO_PKG_VERSION"), "  "),
        "○ Ready",
        "› First Agent · Alpha One ✎ can edit   ○ other",
        "Ask First   Shift+Tab · mode",
        "First Agent · Alpha One · Low",
    ] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
    // Twice round, back to where it began.
    keys.write_all(b"\x1b[Z").unwrap();
    until(&mut all, "Plan Only\x1b[0m");
    keys.write_all(b"\x1b[Z").unwrap();
    until(&mut all, "Ask First\x1b[0m");
    keys.write_all(b"hello\n").unwrap();
    // Its answer and its end can come in one frame, or in one each.
    let mut shown = String::new();
    loop {
        shown.push_str(&until(&mut all, "\x1b[?25h"));
        if shown.contains("hi there") && shown.contains("✓ Finished") {
            break;
        }
    }
    keys.write_all(b"@other hello too\n").unwrap();
    until(&mut all, "Answer › ");
    std::thread::sleep(std::time::Duration::from_millis(600));
    keys.write_all(b"yes\n").unwrap();
    until(&mut all, "me too");
    let shown = plain(&all);
    let list = "● First Agent · Alpha One   › Second Agent ✎ can edit";
    assert!(shown.contains(list), "{shown}");
    // The rest of that frame, with the message box.
    until(&mut all, "\x1b[?25h");
    keys.write_all(b"/quit\n").unwrap();
    drop(keys);
    assert!(chat.wait().unwrap().success());
    for (colour, name, said) in [
        ("36", "First Agent", "hi there"),
        ("35", "Second Agent", "me too"),
    ] {
        for drawn in [
            format!("\x1b[1;{colour}m● {name}\x1b[0m"),
            format!("\x1b[{colour}m│ \x1b[0m{said}"),
            format!("\x1b[1;{colour}m› \x1b[0m"),
        ] {
            assert!(all.contains(&drawn), "{drawn:?} is not in {all:?}");
        }
    }
    // None of the program's own making, and nothing behind the text.
    for code in all.split("\x1b[").skip(1) {
        let Some((codes, _)) = code.split_once('m') else {
            continue;
        };
        if codes.chars().all(|c| c.is_ascii_digit() || c == ';') {
            let own = |code: &str| matches!(code.parse(), Ok(0 | 1 | 2 | 30..=37 | 90..=97));
            assert!(codes.split(';').all(own), "{codes}");
        }
    }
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
    let mut chat = at_a_terminal_after(&sandbox, &path, begin, "chat --screen");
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

// Whether to leave is asked as any other question is: in the message box, which
// keeps what was typed of a message.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_asks_whether_to_wait_or_to_stop_in_its_message_box() {
    use std::io::Write;
    use support::{Step, chunk, done, expect, opening, shell};
    let sandbox = Sandbox::new();
    let go = sandbox.root.join("go");
    let mut steps = opening();
    steps.extend([
        expect(r#""method":"session/prompt""#),
        chunk("at it"),
        shell(&format!(
            "until [ -e '{}' ]; do /bin/sleep .1; done",
            go.display()
        )),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let begin = "export TERM=xterm; /bin/stty rows 24 cols 90";
    let mut chat = at_a_terminal_after(&sandbox, &path, begin, "chat --screen");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    read_until(&screen, "● Fake 1.0");
    keys.write_all(b"hello\n").unwrap();
    read_until(&screen, "│ at it");
    keys.write_all(b"/quit\n").unwrap();
    let asks = [
        "? Still going: this turn.",
        "Answer › ",
        "wait or stop   Enter · answer",
    ];
    drawn_until(&screen, &asks);
    std::thread::sleep(std::time::Duration::from_millis(600));
    keys.write_all(b"wait\n").unwrap();
    read_until(&screen, "H› ");
    std::fs::write(&go, "").unwrap();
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

// While another chat has the folder nobody here is said to be able to edit, and
// the one the message goes to is the one it was typed for.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_tells_of_no_one_who_can_edit_while_another_chat_has_the_folder() {
    use std::io::Write;
    use support::{Step, done, expect, opening_as};
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let other = sandbox.root.join("bin/other");
    let mut steps = opening_as("Other", serde_json::json!(null));
    steps.extend([
        expect(r#""method":"session/prompt""#),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    support::plant_agent(&other, &steps);
    let added = [
        "agent",
        "add",
        "other",
        "--command",
        other.to_str().unwrap(),
    ];
    assert!(sandbox.run(&added, &[("PATH", &path)]).status.success());
    let begin = "export TERM=xterm; /bin/stty rows 30 cols 110";
    let mut chat = at_a_terminal_after(&sandbox, &path, begin, "chat --screen");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    read_until(&screen, "› Fake ✎ can edit   ○ other");
    let folder = take_folder(&sandbox);
    keys.write_all(b"@other hello\n").unwrap();
    drawn_until(
        &screen,
        &["● Fake   › Other\x1b[K", "Ctrl-C stops waiting)"],
    );
    drop(folder);
    drawn_until(&screen, &["● Fake   › Other ✎ can edit", "✓ Finished"]);
    keys.write_all(b"/quit\n").unwrap();
    drop(keys);
    let ended = ended_within(&mut chat, PATIENCE);
    assert!(ended.is_some_and(|status| status.success()));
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
        use std::io::Write;
        std::thread::sleep(std::time::Duration::from_millis(600));
        self.drawn.clear();
        self.keys.write_all(keys.as_bytes()).unwrap();
        self.until(parts);
    }

    fn until(&mut self, parts: &[&str]) {
        self.wait_for(|drawn| parts.iter().all(|part| drawn.contains(part)));
    }

    fn wait_for(&mut self, ready: impl Fn(&str) -> bool) {
        let until = std::time::Instant::now() + PATIENCE;
        while !ready(&self.drawn) {
            assert!(std::time::Instant::now() < until, "{:?}", self.drawn);
            self.drawn += &read_until(&self.screen, "\x1b[?2026l");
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

    let mut chat = Shown::new(&sandbox, &path, &format!("resume {id} --screen"));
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

// A retry that is not sent leaves the screen with the agent that works here: after a
// no, where the other cannot be started, and where the person would not wait for the
// folder. Until then it tells of the other, also while that one still starts.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_goes_back_once_a_retry_is_not_sent() {
    use support::{Step, opening, opening_as, plant_agent, prompts, shell};
    let sandbox = Sandbox::new();
    let (path, id) = handoff_cut_short(&sandbox);
    let [to_fake, to_other, go] = ["to-fake", "to-other", "go"].map(|name| sandbox.root.join(name));
    let fake = answering(&to_fake, opening(), &[]);
    plant_agent(&sandbox.root.join("bin/opencode"), &fake);
    let waits = format!("until [ -e '{}' ]; do /bin/sleep .1; done", go.display());
    let program = sandbox.root.join("other");
    plant_agent(&program, &[shell(&waits), Step::Exit(4)]);
    let [fake_here, fake_next, other_here, other_next, edits] = LISTED;
    let goes = format!("{fake_here}   {other_next}");
    let (retry, asks) = ("/retry\n", ["no cancels the retry", "Answer › "]);

    let mut chat = Shown::new(&sandbox, &path, &format!("resume {id} --screen"));
    chat.until(&["› Fake", "/retry previews"]);
    let stays = format!("{fake_next}{edits}   \x1b[35m○ Other\x1b[0m");
    chat.types(retry, &asks);
    chat.types("no\n", &["retry cancelled; still Fake"]);
    chat.tells(&stays, "Fake", "36");

    chat.types(retry, &asks);
    chat.types("yes\n", &["(starting other)"]);
    chat.tells(&goes, "Other", "35");
    std::fs::write(&go, "").unwrap();
    chat.until(&["could not be started", &stays]);
    chat.tells(&stays, "Fake", "36");

    let other = opening_as("Other", serde_json::json!(null));
    plant_agent(&program, &answering(&to_other, other, &["looks right"]));
    let folder = take_folder(&sandbox);
    chat.types(retry, &asks);
    chat.types("yes\n", &["Ctrl-C stops waiting)"]);
    chat.tells(&goes, "Other", "35");
    let stopped = "(no longer waiting: it was not sent)";
    chat.types("\x03", &[stopped, "still Fake", fake_next]);
    let busy = format!("{fake_next}   {other_here}");
    chat.tells(&busy, "Fake", "36");
    chat.drawn.clear();
    drop(folder);
    // The sign comes back without a keystroke, and goes if the folder is taken again.
    let free = format!("{fake_next}{edits}   {other_here}");
    chat.until(&[&free]);
    chat.tells(&free, "Fake", "36");
    chat.drawn.clear();
    let folder = take_folder(&sandbox);
    chat.until(&[&busy]);
    drop(folder);
    assert!(prompts(&to_other).is_empty());

    chat.types(retry, &asks);
    chat.types("yes\n", &["looks right"]);
    chat.tells(&format!("{goes}{edits}"), "Other", "35");
    chat.quits();
    let sent = prompts(&to_other);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].last().unwrap(), "review it");
    assert!(prompts(&to_fake).is_empty());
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
    let mut chat = Shown::new(sandbox, &path, &format!("resume {id} --screen"));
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

#[cfg(target_os = "linux")]
#[test]
fn the_screen_drops_a_mode_picked_for_a_cancelled_retry() {
    let sandbox = Sandbox::new();
    let (mut chat, _folder, sent) = waiting_retry(&sandbox);
    chat.types("\x1b[Z", &["Inspect"]);
    chat.types("\x03", &["still Fake", "› Fake"]);
    let refused = "mode not changed: it was picked for Other, and Fake works now";
    chat.wait_for(|drawn| drawn.contains(refused) || drawn.contains("Answer ›"));
    assert!(chat.drawn.contains(refused), "{:?}", chat.drawn);
    assert!(
        !chat.drawn.contains("? Send it to Fake"),
        "{:?}",
        chat.drawn
    );
    assert!(!chat.drawn.contains("Answer ›"), "{:?}", chat.drawn);
    chat.quits();
    only_opened(sent);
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

    let mut chat = Shown::new(&sandbox, &path, "chat --agent opencode --screen");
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

// A chat that is reopened looks as it did: each agent in the colour it had, one
// that is none of the person's any more too, what came after its turn as its own
// words, and how its turn ended as none of them.
#[cfg(target_os = "linux")]
#[test]
fn a_reopened_screen_shows_each_in_the_colour_it_had() {
    use support::{Step, chunk, done, expect, opening, opening_as, shell};
    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([
        expect(r#""method":"session/prompt""#),
        chunk("hi there"),
        done(3, "max_tokens"),
        // By then its turn is over here too.
        shell("/bin/sleep 1"),
        chunk("late\n(now Codex)\n"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let other = sandbox.root.join("bin/other");
    let mut steps = opening_as("Fake", serde_json::json!(null));
    steps.extend([
        expect(r#""method":"session/prompt""#),
        chunk("me too"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    support::plant_agent(&other, &steps);
    let added = [
        "agent",
        "add",
        "other",
        "--command",
        other.to_str().unwrap(),
    ];
    assert!(sandbox.run(&added, &[("PATH", &path)]).status.success());
    let mut chat = at_a_terminal_after(&sandbox, &path, "/bin/stty cols 200", "chat");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    use std::io::Write;
    read_until(&screen, "> ");
    keys.write_all(b"hello\n").unwrap();
    read_until(&screen, "(now Codex)");
    keys.write_all(b"@other go\n").unwrap();
    read_until(&screen, "yes or no? ");
    std::thread::sleep(std::time::Duration::from_millis(600));
    keys.write_all(b"yes\n").unwrap();
    read_until(&screen, "me too");
    keys.write_all(b"/quit\n").unwrap();
    drop(keys);
    assert!(chat.wait().unwrap().success());
    let id = sandbox.held();
    let removed = sandbox.run(&["agent", "remove", "opencode"], &[("PATH", &path)]);
    assert!(removed.status.success(), "{}", stderr(&removed));

    // ⚠ It calls itself otherwise now: what both said as `Fake` is still told apart.
    let mut steps = opening_as("Fake Pro", serde_json::json!(null));
    steps.push(Step::UntilInputCloses);
    support::plant_agent(&other, &steps);
    let begin = "unset NO_COLOR; export TERM=xterm; /bin/stty rows 40 cols 110";
    let line = format!("resume {id} --agent other --screen");
    let mut chat = at_a_terminal_after(&sandbox, &path, begin, &line);
    let screen = chat.stdout.take().unwrap();
    let shown = read_until(&screen, "me too");
    chat.stdin.take().unwrap().write_all(b"/quit\n").unwrap();
    assert!(chat.wait().unwrap().success());
    for drawn in [
        "\x1b[1;36m● Fake (opencode)\x1b[0m",
        "\x1b[36m│ \x1b[0mhi there",
        "H\x1b[1m(its turn ended: max_tokens)\x1b[0m",
        "H\x1b[1m(Fake said this after its turn had ended)\x1b[0m",
        "\x1b[36m│ \x1b[0mlate",
        "\x1b[36m│ \x1b[0m(now Codex)",
        "\x1b[1;35m● Fake (other)\x1b[0m",
        "\x1b[35m│ \x1b[0mme too",
    ] {
        assert!(shown.contains(drawn), "{drawn:?} is not in {shown:?}");
    }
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
            "{command} --screen; status=$?; \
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
    read_until(screen, "? $ rm -rf out");
    // The row breaks where the folder's name, which differs by run, puts it.
    let warned = read_until(screen, "once)");
    let rows = warned.split("\\\x1b[K");
    let unbroken: String = rows
        .map(|row| match row.split_once("H    ") {
            Some((place, rest)) if place.starts_with("\x1b[") => rest,
            _ => row,
        })
        .collect();
    assert!(
        unbroken.contains("only yes, in full, allows it"),
        "{warned}"
    );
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
    keys.write_all(b"\x03").unwrap();
    read_until(screen, "(stopped)");
    keys.write_all(b"/quit\n").unwrap();
    restored(chat);

    let mut reopened = opening();
    reopened.push(Step::UntilInputCloses);
    support::plant_agent(&sandbox.root.join("bin/opencode"), &reopened);
    let mut chat = start(&format!("resume {}", sandbox.held()));
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.as_ref().unwrap();
    read_until(screen, "Finished both.");
    keys.write_all(b"\x04").unwrap();
    restored(chat);
}

// The screen is drawn for what happens: another size has all of it drawn in
// that, Ctrl-L again as it is, and a key only the row it is typed in. The wheel,
// which a terminal sends as arrows, moves the chat, and the arrows the cursor.
#[cfg(target_os = "linux")]
#[test]
fn the_screen_follows_the_window_and_sends_only_what_changed() {
    use std::io::Write;
    use support::{Step, chunk, done, expect, opening, shell};
    let sandbox = Sandbox::new();
    let go = sandbox.root.join("go");
    let mut steps = opening();
    let lines: String = (0..40).map(|n| format!("line {n};\n")).collect();
    steps.extend([
        expect(r#""text":"ab c d""#),
        chunk(&lines),
        shell(&format!(
            "until [ -e '{}' ]; do /bin/sleep .1; done",
            go.display()
        )),
        chunk("and on\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let tty = sandbox.root.join("tty");
    let begin = format!(
        "/usr/bin/tty >'{}'; export TERM=xterm; /bin/stty rows 24 cols 90",
        tty.display()
    );
    let mut chat = at_a_terminal_after(&sandbox, &path, &begin, "chat --screen");
    let mut keys = chat.stdin.take().unwrap();
    let screen = chat.stdout.take().unwrap();
    let ends = "\x1b[?2026l";
    read_until(&screen, "● Fake 1.0");
    read_until(&screen, ends);
    let rule = |columns: usize| format!("H{}\x1b[K", "─".repeat(columns - 1));

    // `acd`, the cursor moved in three ways terminals have, and letters put in.
    keys.write_all(b"acd").unwrap();
    let typed = read_until(&screen, "› acd\x1b7\x1b[K");
    assert!(
        !typed.contains("Telmoni") && !typed.contains('─'),
        "{typed:?}"
    );
    keys.write_all(b"\x1b[D \x1bOD\x1b[1;5D").unwrap();
    read_until(&screen, "› \x1b7ac d\x1b[K");
    keys.write_all(b"\x1b[Cb ").unwrap();
    read_until(&screen, "› ab \x1b7c d\x1b[K");

    let tty = std::fs::read_to_string(&tty).unwrap();
    let size = |columns: &str| {
        let set = Command::new("/bin/stty")
            .args(["-F", tty.trim(), "cols", columns])
            .status();
        assert!(set.unwrap().success());
    };
    size("70");
    read_until(&screen, "\x1b[H\x1b[J");
    read_until(&screen, &rule(70));
    read_until(&screen, ends);
    keys.write_all(b"\x0c").unwrap();
    read_until(&screen, "\x1b[H\x1b[J");
    read_until(&screen, "● Fake 1.0");
    read_until(&screen, &rule(70));
    read_until(&screen, ends);

    keys.write_all(b"\n").unwrap();
    read_until(&screen, "line 39;");
    read_until(&screen, ends);
    keys.write_all(b"\x1b[A\x1bOA\x1b[A").unwrap();
    read_until(&screen, "PgDn · newer");
    // What comes below there leaves every row of the chat as it is.
    std::fs::write(&go, "").unwrap();
    let finished = read_until(&screen, "✓ Finished");
    assert!(!finished.contains("and on") && !finished.contains("line"));
    keys.write_all(b"\x1b[6~").unwrap();
    read_until(&screen, "and on");
    keys.write_all(b"/quit\n").unwrap();
    let ended = ended_within(&mut chat, PATIENCE);
    assert!(ended.is_some_and(|status| status.success()));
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
    let mut chat = at_a_terminal_after(&sandbox, &path, &begin, "chat --screen");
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
        let line = "chat --screen; status=$?; after=$(/bin/stty -g) || exit 1; \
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
