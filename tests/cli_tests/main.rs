//! The `telmoni` binary itself: what `main.rs` reads, where its files land,
//! and what reaches stdout and stderr.
//!
//! ⚠ Each run gets a home and a working directory of its own under the system
//! temp directory, and an environment holding nothing but that home: the
//! person's real configuration, credentials, `.env` and `TELMONI_*`
//! variables never reach it. No command run here makes a request, but to a
//! listener the test owns on this machine.

#[cfg(unix)]
#[path = "../support/mod.rs"]
mod support;

mod account;
mod agents;
mod chat;
mod checks;
mod editor;
mod evals;
mod memories;
mod terminal;

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static RUN: AtomicU64 = AtomicU64::new(1);

/// A home directory and a working directory of the test's own.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let n = RUN.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("telmoni-cli-{}-{n}", std::process::id()));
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

    /// Where `dirs::config_dir()` puts the CLI's files under this home.
    fn telmoni_dir(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home()
                .join("Library")
                .join("Application Support")
                .join("telmoni")
        } else {
            self.home().join(".config").join("telmoni")
        }
    }

    /// `telmoni <args>` with `HOME` and `env` as its whole environment, and
    /// nothing on standard input.
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.command(args, env).output().unwrap()
    }

    fn command(&self, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_telmoni"));
        command
            .args(args)
            .current_dir(self.work())
            .env_clear()
            .env("HOME", self.home())
            .envs(profile())
            .envs(env.iter().copied());
        command
    }
}

/// Where a binary built to measure coverage writes what it ran, when the
/// tests are run for that: else it would write into the folder it works in.
fn profile() -> Option<(&'static str, std::ffi::OsString)> {
    std::env::var_os("LLVM_PROFILE_FILE").map(|file| ("LLVM_PROFILE_FILE", file))
}

/// Whether the macOS Keychain holds the item the binary keeps the
/// credentials file at `path` under: a sandbox's home names an item of its
/// own, so this never reads a person's login.
#[cfg(target_os = "macos")]
fn in_keychain(path: &std::path::Path) -> bool {
    Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", "telmoni", "-a"])
        .arg(path)
        .output()
        .is_ok_and(|out| out.status.success())
}

/// Whether the saved login is anywhere the binary keeps one.
fn saved(path: &std::path::Path) -> bool {
    #[cfg(target_os = "macos")]
    if in_keychain(path) {
        return true;
    }
    path.exists()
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

/// A platform of the test's own on this machine: it answers one request a
/// connection from `answers`, in order, and hands back what it was sent.
fn platform(
    answers: Vec<(u16, impl Into<String>)>,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader, Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let answers: Vec<_> = answers
        .into_iter()
        .map(|(status, body)| (status, body.into()))
        .collect();
    let served = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, body) in answers {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut request = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0, "request cut short");
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                request.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            let mut sent = vec![0; length];
            reader.read_exact(&mut sent).unwrap();
            request.push_str(&String::from_utf8_lossy(&sent));
            requests.push(request);
            let answer = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            reader.get_mut().write_all(answer.as_bytes()).unwrap();
        }
        requests
    });
    (endpoint, served)
}

/// A stand-in agent planted as `opencode` on a `PATH` of the sandbox's own,
/// and added; returns that `PATH`.
#[cfg(unix)]
fn added_agent(sandbox: &Sandbox, steps: &[support::Step]) -> String {
    let bin = sandbox.root.join("bin");
    support::plant_agent(&bin.join("opencode"), steps);
    let path = bin.to_str().unwrap().to_owned();
    let added = sandbox.run(&["agent", "add", "opencode"], &[("PATH", &path)]);
    assert!(added.status.success(), "{}", stderr(&added));
    path
}

/// Install a real registry entry backed by the suite's stand-in and loopback listeners.
#[cfg(unix)]
fn install_stand_in(sandbox: &Sandbox, mut steps: Vec<support::Step>) {
    use telmoni::agents::Roots;
    use telmoni::agents::install::registry as read_registry;
    use telmoni::commands::agent::install_listed;

    let program = sandbox.root.join("fixture");
    steps.insert(
        0,
        support::shell(r#"[ "$TELMONI_AGENT_TEST" = ready ] && [ "$NO_BROWSER" = 1 ] || exit 18"#),
    );
    support::plant_agent(&program, &steps);
    let script = std::fs::read_to_string(program).unwrap();
    let sum = ring::digest::digest(&ring::digest::SHA256, script.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let (archive, build) = platform(vec![(200, script)]);
    let target = format!(
        "{}-{}",
        if cfg!(target_os = "macos") {
            "darwin"
        } else {
            std::env::consts::OS
        },
        std::env::consts::ARCH
    );
    let entry = serde_json::json!({"agents":[{
        "id":"opencode", "name":"Fixture", "version":"1.0.0",
        "distribution":{"binary":{target:{"archive":archive, "sha256":sum, "cmd":"worker", "env":{"TELMONI_AGENT_TEST":"ready","NO_BROWSER":"0"}}}}
    }]});
    let (registry, catalog) = platform(vec![(200, entry.to_string())]);
    let roots = Roots {
        installed: Some(sandbox.telmoni_dir().join("agents")),
        registry,
        ..Roots::default()
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let config = sandbox.telmoni_dir().join("config.json");
    let said = runtime
        .block_on(async {
            let offered = read_registry(&roots.registry).await?;
            install_listed(&offered, "opencode", &roots, &config).await
        })
        .unwrap();
    assert_eq!(said, ["✓ Installed opencode 1.0.0 (Fixture), and added it"]);
    assert_eq!(catalog.join().unwrap().len(), 1);
    assert_eq!(build.join().unwrap().len(), 1);
}

/// A stand-in that answers `hello` with `hi there`, once.
#[cfg(unix)]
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
#[cfg(unix)]
fn typed(sandbox: &Sandbox, args: &[&str], path: &str, typed: &[u8]) -> Output {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = sandbox
        .command(args, &[("PATH", path)])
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
    child.wait_with_output().unwrap()
}

/// A chat that ends with its test: one left running would hold open every
/// terminal it was started beside.
#[cfg(unix)]
struct Ended(std::process::Child);

#[cfg(unix)]
impl Drop for Ended {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A chat on a terminal of the test's own, 80 columns by 24 lines.
#[cfg(unix)]
struct OnATerminal {
    child: Ended,
    master: std::fs::File,
    slave: std::fs::File,
    original: nix::sys::termios::Termios,
    output: std::sync::mpsc::Receiver<Vec<u8>>,
    /// All the chat has written that was read, and how far into it was waited for.
    written: std::cell::RefCell<(Vec<u8>, usize)>,
    reader: std::thread::JoinHandle<()>,
}

#[cfg(unix)]
impl OnATerminal {
    fn chat(sandbox: &Sandbox, path: &str) -> Self {
        Self::running(sandbox, &["chat"], path)
    }

    /// `telmoni <args>` on the terminal.
    fn running(sandbox: &Sandbox, args: &[&str], path: &str) -> Self {
        use nix::pty::{Winsize, openpty};
        use std::fs::File;
        use std::io::Read;
        let size = Winsize {
            ws_row: 24,
            ws_col: 80,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let tty = openpty(Some(&size), None).unwrap();
        // Copies, which no other test's chat inherits.
        let slave = File::from(tty.slave).try_clone().unwrap();
        let original = nix::sys::termios::tcgetattr(&slave).unwrap();
        let master = File::from(tty.master).try_clone().unwrap();
        let child = sandbox
            .command(args, &[("PATH", path), ("TERM", "xterm")])
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave.try_clone().unwrap())
            .spawn()
            .unwrap();
        let mut reader = master.try_clone().unwrap();
        let (send, output) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut bytes = [0; 1024];
            while let Ok(n) = reader.read(&mut bytes) {
                if n == 0 || send.send(bytes[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            child: Ended(child),
            master,
            slave,
            original,
            output,
            written: std::cell::RefCell::default(),
            reader,
        }
    }

    /// Waits for the chat to write `needle` after what was last waited for.
    fn until(&self, needle: &[u8]) {
        self.until_one_of(&[needle]);
    }

    /// Waits for the first of `needles` to be written after what was last
    /// waited for, and says which it was.
    fn until_one_of(&self, needles: &[&[u8]]) -> usize {
        let (written, from) = &mut *self.written.borrow_mut();
        loop {
            let seen = &written[*from..];
            let found = needles.iter().enumerate().filter_map(|(which, needle)| {
                let at = seen
                    .windows(needle.len())
                    .position(|part| part == *needle)?;
                Some((at + needle.len(), which))
            });
            if let Some((end, which)) = found.min() {
                *from += end;
                return which;
            }
            let more = self.output.recv_timeout(std::time::Duration::from_secs(8));
            let awaited: Vec<_> = needles.iter().map(|n| String::from_utf8_lossy(n)).collect();
            let got = String::from_utf8_lossy(seen);
            written.extend(more.unwrap_or_else(|_| panic!("no {awaited:?} in {got:?}")));
        }
    }

    fn keys(&mut self, keys: &[u8]) {
        use std::io::Write;
        self.master.write_all(keys).unwrap();
    }

    fn confirm(&mut self, done: &[u8]) {
        self.until(b"yes or no? ");
        self.answer_yes(b"yes\r", done);
    }

    #[cfg(target_os = "linux")]
    fn confirm_check(&mut self) {
        self.until(b"? Start this check?");
        self.answer_yes(b"yes\n", b"(check \xc2\xb7 opencode \xc2\xb7 starting)");
    }

    /// The CLI rejects answers typed before the question could be read.
    fn answer_yes(&mut self, keys: &[u8], done: &[u8]) {
        loop {
            self.keys(keys);
            if self.until_one_of(&[done, b"answer it again)"]) == 0 {
                break;
            }
        }
    }

    /// The chat ended well and left the terminal in the mode it found:
    /// all it wrote there.
    fn ended(self) -> Vec<u8> {
        let (status, written) = self.ended_with();
        assert_eq!(status, Some(0));
        written
    }

    /// The command ended and left the terminal in the mode it found: its
    /// exit status, and all it wrote there.
    fn ended_with(mut self) -> (Option<i32>, Vec<u8>) {
        let status = self.child.0.wait().unwrap().code();
        let restored = nix::sys::termios::tcgetattr(&self.slave).unwrap();
        #[cfg(target_os = "macos")]
        {
            // Darwin sets PENDIN when canonical input resumes and clears it on input.
            let settings = |mode: nix::sys::termios::Termios| {
                let mut raw = nix::libc::termios::from(mode);
                raw.c_lflag &= !nix::libc::PENDIN;
                raw
            };
            assert_eq!(settings(restored), settings(self.original));
        }
        #[cfg(not(target_os = "macos"))]
        assert_eq!(restored, self.original);
        drop(self.slave);
        self.reader.join().unwrap();
        let (mut written, _) = self.written.into_inner();
        written.extend(self.output.try_iter().flatten());
        (status, written)
    }
}

/// The rows a terminal shows once `written` is: text, and the moves and
/// erasures a chat writes there.
#[cfg(unix)]
fn drawn(written: &[u8]) -> Vec<String> {
    let mut rows = vec![Vec::new()];
    let (mut row, mut column) = (0_usize, 0_usize);
    let text = String::from_utf8_lossy(written);
    let mut rest = text.chars();
    while let Some(c) = rest.next() {
        match c {
            '\r' => column = 0,
            '\n' => row += 1,
            '\x1b' => {
                assert_eq!(rest.next(), Some('['));
                let mut count = String::new();
                let end = loop {
                    match rest.next().unwrap() {
                        end @ '@'..='~' => break end,
                        c => count.push(c),
                    }
                };
                match (end, count.parse().unwrap_or(1)) {
                    ('A', up) => row = row.checked_sub(up).unwrap(),
                    ('B', down) => row += down,
                    ('C', right) => column += right,
                    ('K', _) if count.is_empty() => rows[row].truncate(column),
                    ('J', _) if count.is_empty() => {
                        rows[row].truncate(column);
                        rows.truncate(row + 1);
                    }
                    // A colour or a mode draws nothing.
                    ('m' | 'h' | 'l', _) => {}
                    _ => panic!("\\x1b[{count}{end} is not drawn here"),
                }
            }
            c => {
                // A row that wrapped, or scrolled away, is not drawn here.
                assert!(column < 80 && row < 24);
                if rows[row].len() <= column {
                    rows[row].resize(column + 1, ' ');
                }
                rows[row][column] = c;
                column += 1;
            }
        }
        if rows.len() <= row {
            rows.resize(row + 1, Vec::new());
        }
    }
    let mut rows: Vec<String> = rows
        .iter()
        .map(|row| row.iter().collect::<String>().trim_end().to_owned())
        .collect();
    while rows.last().is_some_and(String::is_empty) {
        rows.pop();
    }
    rows
}

/// The person's own Git in the sandbox's working directory.
#[cfg(unix)]
fn git(sandbox: &Sandbox, args: &[&str]) {
    let done = Command::new("/usr/bin/git")
        .args([
            "-c",
            "user.name=Dev",
            "-c",
            "user.email=dev@example.invalid",
        ])
        .args(args)
        .current_dir(sandbox.work())
        .env_clear()
        .env("HOME", sandbox.home())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(done.status.success(), "{args:?}: {}", stderr(&done));
}

/// A working directory that is a checkout whose last commit has `a.txt`
/// say one, and whose working files have it say two beside a file that
/// may hold a secret.
#[cfg(unix)]
fn says_two_uncommitted(sandbox: &Sandbox) {
    git(sandbox, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(sandbox.work().join("a.txt"), "one\n").unwrap();
    git(sandbox, &["add", "."]);
    git(sandbox, &["commit", "--quiet", "-m", "first"]);
    std::fs::write(sandbox.work().join("a.txt"), "two\n").unwrap();
    std::fs::write(sandbox.work().join(".env"), "KEY=synthetic-value\n").unwrap();
}
