//! The `telmoni` binary itself: what `main.rs` reads, where its files land,
//! and what reaches stdout and stderr.
//!
//! ⚠ Each run gets a home and a working directory of its own under the system
//! temp directory, and an environment holding nothing but that home: the
//! person's real configuration, credentials, `.env` and `TELMONI_*`
//! variables never reach it. No command run here makes a request, but to a
//! listener the test owns on this machine.

#[cfg(unix)]
mod support;

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

const ACME: &str = "0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f04";
const LAB: &str = "0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f05";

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
            .envs(env.iter().copied());
        command
    }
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

/// The transport's refusal of plain HTTP to another host, before any socket.
const CLEARTEXT_REFUSED: &str = "refusing to send credentials over unencrypted HTTP";

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

// Signed out, status prints the endpoint it would sign in against, when one
// is set, on stdout and the refusal on stderr, and exits 4; with --json
// stdout stays empty. TELMONI_ENDPOINT is read, and a blank one is no value.
#[test]
fn signed_out_status_names_the_endpoint() {
    let sandbox = Sandbox::new();

    let out = sandbox.run(&["status"], &[]);
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(stdout(&out), "");
    assert!(stderr(&out).contains("Not signed in"), "{}", stderr(&out));

    let out = sandbox.run(&["status"], &[("TELMONI_ENDPOINT", "localhost:3000")]);
    assert_eq!(stdout(&out), "Endpoint: http://localhost:3000\n");

    let out = sandbox.run(&["status"], &[("TELMONI_ENDPOINT", "  ")]);
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(stdout(&out), "");

    let out = sandbox.run(&["whoami", "--json"], &[]);
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(stdout(&out), "");
}

// The configuration file lives in the configuration directory, never the
// working directory; the environment wins over it; a malformed one is a note
// and the defaults.
#[test]
fn configuration_file_through_the_binary() {
    let sandbox = Sandbox::new();
    let path = sandbox.telmoni_dir().join("config.json");

    let out = sandbox.run(
        &["config", "set", "endpoint", "https://config.example"],
        &[],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(path.exists());
    assert_eq!(std::fs::read_dir(sandbox.work()).unwrap().count(), 0);

    let out = sandbox.run(&["config", "get", "endpoint"], &[]);
    assert_eq!(stdout(&out), "https://config.example\n");

    let out = sandbox.run(&["config", "list"], &[]);
    assert!(
        stdout(&out).contains("endpoint:      https://config.example"),
        "{}",
        stdout(&out)
    );

    let out = sandbox.run(&["status"], &[]);
    assert_eq!(stdout(&out), "Endpoint: https://config.example\n");

    let out = sandbox.run(&["status"], &[("TELMONI_ENDPOINT", "https://env.example")]);
    assert_eq!(stdout(&out), "Endpoint: https://env.example\n");

    // An unknown key is a usage error, as a mistyped flag is, naming the keys.
    let out = sandbox.run(&["config", "get", "colour"], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("invalid value 'colour'") && stderr(&out).contains("workspace"),
        "{}",
        stderr(&out)
    );

    // A refused choice preserves the last valid ID.
    let out = sandbox.run(&["config", "set", "workspace", ACME], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    for bad in [
        "Acme",
        "acme/web",
        "",
        &ACME.to_uppercase(),
        &ACME.replace('-', ""),
        &format!("{{{ACME}}}"),
    ] {
        let out = sandbox.run(&["config", "set", "workspace", bad], &[]);
        assert_eq!(out.status.code(), Some(1));
        assert!(stderr(&out).contains("workspace ID"), "{}", stderr(&out));
    }
    let out = sandbox.run(&["config", "get", "workspace"], &[]);
    assert_eq!(stdout(&out), format!("{ACME}\n"));
    let out = sandbox.run(&["config", "list"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out)
            .lines()
            .any(|line| line.trim() == format!("workspace:     {ACME}"))
    );

    std::fs::write(
        &path,
        r#"{"endpoint":"HTTPS://deploy.example?private-marker","workspace":"acme"}"#,
    )
    .unwrap();
    for args in [&["config", "get", "endpoint"][..], &["config", "list"]] {
        let out = sandbox.run(args, &[]);
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(stdout(&out), "");
        assert!(stderr(&out).contains("endpoint from the configuration file"));
        assert!(!stderr(&out).contains("private-marker"));
    }
    let out = sandbox.run(&["config", "get", "workspace"], &[]);
    assert_eq!(stdout(&out), "acme\n");
    let out = sandbox.run(&["config", "set", "endpoint", "deploy.example"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));

    // A hand-edited value is shown without what could disguise it.
    std::fs::write(
        &path,
        r#"{"workspace":"\u001b[31macme\nSigned in as root","output_format":"\u001b]0;x\u0007"}"#,
    )
    .unwrap();
    for args in [&["config", "list"][..], &["config", "get", "workspace"]] {
        let out = sandbox.run(args, &[]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(
            !stdout(&out).contains('\u{1b}') && !stdout(&out).contains("\nSigned in"),
            "{}",
            stdout(&out)
        );
    }

    // A file that does not parse: a note and the defaults, and for `config`
    // the one error.
    std::fs::write(&path, "{ not json").unwrap();
    let out = sandbox.run(&["status"], &[]);
    assert!(
        stderr(&out).contains("note: could not load config file"),
        "{}",
        stderr(&out)
    );
    assert_eq!(stdout(&out), "");
    let out = sandbox.run(&["config", "list"], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stderr(&out).matches("parsing config file").count(), 1);
}

// With no endpoint from the flag, the environment or the config file, login
// refuses before any request, and says how to name one; a key flag is no
// flag of login's.
#[test]
fn login_without_an_endpoint_names_the_ways_to_set_one() {
    let sandbox = Sandbox::new();

    let out = sandbox.run(&["login"], &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert_eq!(stdout(&out), "");
    for named in ["--endpoint", "TELMONI_ENDPOINT", "config set endpoint"] {
        assert!(stderr(&out).contains(named), "{}", stderr(&out));
    }
    let out = sandbox.run(&["login", "--with-key"], &[]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(!sandbox.telmoni_dir().join("credentials.json").exists());
}

// A debug build reads `.env` from the working directory, after the
// environment; a release build never does, so a checkout it runs in cannot
// redirect it.
#[test]
fn dotenv_only_in_a_debug_build() {
    let sandbox = Sandbox::new();
    std::fs::write(
        sandbox.work().join(".env"),
        "TELMONI_ENDPOINT='https://dotenv.example'\n",
    )
    .unwrap();

    let out = sandbox.run(&["status"], &[]);
    assert_eq!(out.status.code(), Some(4));
    assert!(stderr(&out).contains("Not signed in"));
    let read = if cfg!(debug_assertions) {
        "Endpoint: https://dotenv.example\n"
    } else {
        ""
    };
    assert_eq!(stdout(&out), read);

    let out = sandbox.run(&["status"], &[("TELMONI_ENDPOINT", "https://env.example")]);
    assert_eq!(stdout(&out), "Endpoint: https://env.example\n");
}

// Plain HTTP to another host is refused before any socket, so login saves
// nothing. A saved session is read, kept through a failed request, and
// deleted by logout even when the platform cannot be reached. -v logs to
// stderr, and the token is printed nowhere.
#[test]
fn a_saved_session_outlives_a_failed_request_and_logout_deletes_it() {
    let sandbox = Sandbox::new();
    let path = sandbox.telmoni_dir().join("credentials.json");
    let mut outputs = Vec::new();

    let out = sandbox.run(
        &["-v", "login"],
        &[("TELMONI_ENDPOINT", "http://telmoni.invalid")],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains(CLEARTEXT_REFUSED), "{}", stderr(&out));
    assert!(stderr(&out).contains("DEBUG endpoint"), "{}", stderr(&out));
    assert!(!saved(&path));
    outputs.push(out);

    plant_session(
        &sandbox.telmoni_dir(),
        "http://telmoni.invalid",
        "tmc_secret_token",
    );
    let out = sandbox.run(&["-v", "status"], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains(CLEARTEXT_REFUSED), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("credentials read"),
        "{}",
        stderr(&out)
    );
    assert!(saved(&path));
    outputs.push(out);

    let out = sandbox.run(&["-v", "logout"], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("signed out here, but the platform did not end the session"),
        "{}",
        stderr(&out)
    );
    assert!(!saved(&path));
    outputs.push(out);

    let out = sandbox.run(&["logout"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), "Not signed in\n");

    for out in &outputs {
        assert!(!stdout(out).contains("tmc_secret_token"));
        assert!(!stderr(out).contains("tmc_secret_token"));
    }
}

/// A session saved in `dir` as `telmoni login` saves one, made against
/// `endpoint`: the binary cannot sign in with no platform to confirm it.
fn plant_session(dir: &std::path::Path, endpoint: &str, token: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("credentials.json"),
        serde_json::json!({ "endpoint": endpoint, "token": token, "updated_at": 1 }).to_string(),
    )
    .unwrap();
}

// TELMONI_CONFIG_DIR, an absolute path, holds both files in place of the
// configuration directory, a login per directory, read and signed out by the
// commands run with that value; a relative path is refused, a blank one none.
#[test]
fn a_login_per_configuration_directory() {
    let sandbox = Sandbox::new();
    let endpoint = ("TELMONI_ENDPOINT", "http://telmoni.invalid");
    let default = sandbox.telmoni_dir().join("credentials.json");
    let a = sandbox.root.join("a");
    let b = sandbox.root.join("b");
    let in_a = ("TELMONI_CONFIG_DIR", a.to_str().unwrap());
    let in_b = ("TELMONI_CONFIG_DIR", b.to_str().unwrap());

    // A relative path would be taken against the working directory.
    let out = sandbox.run(&["login"], &[endpoint, ("TELMONI_CONFIG_DIR", "cfg")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("TELMONI_CONFIG_DIR must be an absolute path"),
        "{}",
        stderr(&out)
    );
    assert!(!saved(&default));
    assert_eq!(std::fs::read_dir(sandbox.work()).unwrap().count(), 0);

    // The directory's own configuration file names the endpoint.
    let out = sandbox.run(
        &["config", "set", "endpoint", "http://telmoni.invalid"],
        &[in_a],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(a.join("config.json").exists());
    assert!(!sandbox.telmoni_dir().join("config.json").exists());

    plant_session(&a, "http://telmoni.invalid", "tmc_token_a");
    plant_session(&b, "http://telmoni.invalid", "tmc_token_b");
    assert!(saved(&a.join("credentials.json")));
    assert!(saved(&b.join("credentials.json")));
    assert!(!saved(&default));

    // Each run reads its own directory's login; a blank value is the default's.
    for env in [&[in_a][..], &[endpoint, in_b][..]] {
        let out = sandbox.run(&["status"], env);
        assert_eq!(out.status.code(), Some(1));
        assert!(stderr(&out).contains(CLEARTEXT_REFUSED), "{}", stderr(&out));
    }
    let out = sandbox.run(&["status"], &[endpoint, ("TELMONI_CONFIG_DIR", "  ")]);
    assert_eq!(out.status.code(), Some(4));
    assert!(stderr(&out).contains("Not signed in"), "{}", stderr(&out));

    // The value is trimmed. Each logout's request is refused before any
    // socket, and its directory's session goes all the same.
    let padded = format!(" {} ", a.display());
    let out = sandbox.run(&["logout"], &[("TELMONI_CONFIG_DIR", padded.as_str())]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(!saved(&a.join("credentials.json")));
    assert!(saved(&b.join("credentials.json")));
    let out = sandbox.run(&["logout"], &[endpoint, in_b]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(!saved(&b.join("credentials.json")));
}

/// `workspaces` needs a session, and never sends it in the clear.
#[test]
fn workspaces_needs_a_session_and_keeps_it_from_cleartext() {
    let sandbox = Sandbox::new();
    let out = sandbox.run(&["workspaces"], &[]);
    assert_eq!(out.status.code(), Some(4));
    assert!(stdout(&out).is_empty());
    assert!(stderr(&out).contains("Not signed in"), "{}", stderr(&out));
    assert!(!sandbox.telmoni_dir().join("config.json").exists());
    plant_session(
        &sandbox.telmoni_dir(),
        "http://telmoni.invalid",
        "tmc_secret_token",
    );
    let out = sandbox.run(&["-v", "workspaces"], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains(CLEARTEXT_REFUSED), "{}", stderr(&out));
    for shown in [stdout(&out), stderr(&out)] {
        assert!(!shown.contains("tmc_secret_token"), "{shown}");
    }
}

/// A platform of the test's own on this machine: it answers one request a
/// connection from `answers`, in order, and hands back what it was sent.
fn platform(answers: Vec<(u16, &'static str)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader, Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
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

/// Signed in, each command sends its request as the session and prints the
/// platform's answer; a session the platform refuses is deleted, exit 4.
#[test]
fn signed_in_commands_print_what_the_platform_answers() {
    let sandbox = Sandbox::new();
    const ME: &str = r#"{"id":"p1","email":"ada@example.com","name":null,"display_name":"Ada","expires_in":7200}"#;
    let (endpoint, served) = platform(vec![
        (200, ME),
        (
            200,
            r#"{"workspaces":[{"id":"0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f04","name":"Acme"},{"id":"0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f05","name":"Lab"}]}"#,
        ),
        (200, ME),
        (401, r#"{"error":"A valid CLI session is required."}"#),
    ]);
    plant_session(&sandbox.telmoni_dir(), &endpoint, "tmc_secret_token");
    let set = sandbox.run(&["config", "set", "workspace", ACME], &[]);
    assert!(set.status.success(), "{}", stderr(&set));

    for (args, printed) in [
        (
            &["status"][..],
            format!(
                "Signed in as Ada (ada@example.com)\nEndpoint: {endpoint}\nWorkspace: {ACME}\nSession: ends in 2 hours\n"
            ),
        ),
        (&["workspaces"], format!("* {ACME}  Acme\n  {LAB}  Lab\n")),
    ] {
        let out = sandbox.run(args, &[]);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {}", stderr(&out));
        assert_eq!(stdout(&out), printed, "{args:?}");
        assert!(!stderr(&out).contains("tmc_secret_token"));
    }

    let out = sandbox.run(&["status", "--json"], &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let status: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status["workspace"], ACME);
    let credentials = sandbox.telmoni_dir().join("credentials.json");
    assert!(saved(&credentials));
    let out = sandbox.run(&["whoami"], &[]);
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(stdout(&out), "");
    assert!(
        stderr(&out).contains("Your session has ended"),
        "{}",
        stderr(&out)
    );
    assert!(!saved(&credentials));
    let out = sandbox.run(&["workspaces"], &[]);
    assert_eq!(out.status.code(), Some(4));
    assert!(stderr(&out).contains("Not signed in"), "{}", stderr(&out));

    let requests = served.join().unwrap();
    let user_agent = format!("user-agent: telmoni-cli/{}", env!("CARGO_PKG_VERSION"));
    for (request, line) in requests.iter().zip([
        "GET /cli/v1/me ",
        "GET /cli/v1/workspaces ",
        "GET /cli/v1/me ",
        "GET /cli/v1/me ",
    ]) {
        assert!(request.starts_with(line), "{request}");
        assert!(
            request.contains("authorization: Bearer tmc_secret_token\r\n"),
            "{request}"
        );
        assert!(request.contains(&user_agent), "{request}");
    }
    assert_eq!(requests.len(), 4);
}

/// The configuration directory is never taken against the working directory,
/// and a `TELMONI_CONFIG_DIR` that is not UTF-8 is used, not passed over.
#[cfg(unix)]
#[test]
fn the_configuration_directory_is_absolute_or_refused() {
    use std::os::unix::ffi::OsStringExt;

    let sandbox = Sandbox::new();
    let set = ["config", "set", "workspace", ACME];

    let out = sandbox
        .command(&set, &[])
        .env("HOME", "relative-home")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("no configuration directory"),
        "{}",
        stderr(&out)
    );
    assert_eq!(std::fs::read_dir(sandbox.work()).unwrap().count(), 0);

    let mut named = sandbox.root.join("named").into_os_string().into_vec();
    named.extend([0xff, 0xfe]);
    let named = PathBuf::from(std::ffi::OsString::from_vec(named));
    let out = sandbox
        .command(&set, &[])
        .env("TELMONI_CONFIG_DIR", &named)
        .output()
        .unwrap();
    if out.status.success() {
        assert!(named.join("config.json").is_file());
    } else {
        // A filesystem that refuses these bytes must get the same path from the CLI.
        let error = std::fs::create_dir(&named).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(nix::libc::EILSEQ));
        assert_eq!(out.status.code(), Some(1));
        let diagnostic = stderr(&out);
        assert!(
            diagnostic.contains(named.to_string_lossy().as_ref()),
            "{diagnostic}"
        );
        assert!(diagnostic.contains(&error.to_string()), "{diagnostic}");
    }
    assert!(!sandbox.telmoni_dir().join("config.json").exists());
}

/// A chat in a folder whose name is not UTF-8 is refused before any agent starts.
#[cfg(target_os = "linux")]
#[test]
fn a_chat_in_a_folder_whose_name_is_not_utf8_is_refused() {
    use std::os::unix::ffi::OsStringExt;

    let sandbox = Sandbox::new();
    let started = sandbox.root.join("started");
    let mark = format!("echo started > '{}'", started.display());
    let path = added_agent(&sandbox, &[support::shell(&mark)]);
    let mut named = sandbox.root.join("named").into_os_string().into_vec();
    named.extend([0xff, 0xfe]);
    let named = PathBuf::from(std::ffi::OsString::from_vec(named));
    std::fs::create_dir(&named).unwrap();

    for args in [&["chat"][..], &[]] {
        let out = sandbox
            .command(args, &[("PATH", &path)])
            .current_dir(&named)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert_eq!(
            stderr(&out),
            "this folder's name is not UTF-8, so it cannot be named to an agent\n",
            "{args:?}"
        );
    }
    assert!(!started.exists());
}

/// Output that cannot be written is an error, never a success with less on stdout.
#[cfg(target_os = "linux")]
#[test]
fn output_that_cannot_be_written_is_an_error() {
    let sandbox = Sandbox::new();
    let out = sandbox
        .command(&["config", "list"], &[])
        .stdout(std::fs::File::create("/dev/full").unwrap())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr(&out).contains("writing the output failed"),
        "{}",
        stderr(&out)
    );
}

/// A reader that goes away, as `head` does, ends the output without a panic.
#[test]
fn a_closed_pipe_ends_the_output_quietly() {
    let sandbox = Sandbox::new();
    let mut child = sandbox
        .command(&["config", "list"], &[])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(stderr(&out), "");
}

/// An executable file at `path`, its folders made.
#[cfg(unix)]
fn plant_executable(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

// `agent scan` finds an agent on PATH, one Zed unpacked and one Zed took from
// npm, and nothing the registry lists but Zed never installed or that leads
// outside its folder; add, list and remove keep the chosen ids in config.json
// beside the other settings.
#[cfg(unix)]
#[test]
fn agent_commands_find_add_list_and_remove() {
    let sandbox = Sandbox::new();
    let bin = sandbox.root.join("bin");
    plant_executable(&bin.join("opencode"));
    plant_executable(&bin.join("grok"));
    let path = bin.to_str().unwrap();

    let data = if cfg!(target_os = "macos") {
        sandbox
            .home()
            .join("Library")
            .join("Application Support")
            .join("Zed")
    } else {
        sandbox.home().join(".local").join("share").join("zed")
    };
    let registry = data.join("external_agents").join("registry");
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
    let modules = registry.join("npx/codex-acp/node_modules");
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
    assert_eq!(rows.len(), 4, "{found}");
    assert!(
        rows[0].starts_with("  claude-acp  Claude Agent  0.114.0  -  Zed  "),
        "{found}"
    );
    assert!(
        rows[0].ends_with("/claude-acp/v_0.114.0_aa_bb/claude-agent-acp"),
        "{found}"
    );
    assert!(
        rows[1].starts_with("  codex-acp   Codex         2.13.0   -  Zed  "),
        "{found}"
    );
    assert!(
        rows[2].starts_with("  grok-build  Grok Build             -  PATH "),
        "{found}"
    );
    assert!(rows[2].ends_with("/bin/grok agent stdio"), "{found}");
    assert!(
        rows[3].starts_with("  opencode    OpenCode               -  PATH "),
        "{found}"
    );
    assert!(rows[3].ends_with("/bin/opencode acp"), "{found}");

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

    // Another setting saved afterwards keeps the agents.
    assert!(
        sandbox
            .run(&["config", "set", "output_format", "json"], &[])
            .status
            .success()
    );
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert_eq!(saved["agents"], serde_json::json!(["codex-acp"]));

    let rescan = stdout(&sandbox.run(&["agent", "scan"], &[("PATH", path)]));
    assert!(
        rescan.contains("  codex-acp   Codex         2.13.0   added  Zed  "),
        "{rescan}"
    );

    // Listed with nothing to find it by, the agent is named as gone.
    let list = stdout(&sandbox.run(&["agent", "list"], &[("PATH", path)]));
    assert!(
        list.contains("  codex-acp  Codex  2.13.0  not usable  Zed  ")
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
#[cfg(unix)]
fn added_agent(sandbox: &Sandbox, steps: &[support::Step]) -> String {
    let bin = sandbox.root.join("bin");
    support::plant_agent(&bin.join("opencode"), steps);
    let path = bin.to_str().unwrap().to_owned();
    let added = sandbox.run(&["agent", "add", "opencode"], &[("PATH", &path)]);
    assert!(added.status.success(), "{}", stderr(&added));
    path
}

/// A stand-in editor using the SDK against the installed command in a private home.
#[cfg(unix)]
struct AcpEditor {
    agent: telmoni::acp::Agent,
    inbox: std::sync::mpsc::Receiver<telmoni::acp::Incoming>,
    session: String,
    text: String,
    preview: Vec<String>,
    tools: Vec<String>,
}

#[cfg(unix)]
fn editor_mcp(sandbox: &Sandbox) -> telmoni::acp::protocol::McpServer {
    use telmoni::acp::protocol::{EnvVariable, McpServer, McpServerStdio};
    McpServer::Stdio(
        McpServerStdio::new("fixture", sandbox.root.join("fixture-mcp"))
            .args(vec!["--stdio".into()])
            .env(vec![EnvVariable::new("FIXTURE", "editor")]),
    )
}

#[cfg(unix)]
impl AcpEditor {
    fn open(sandbox: &Sandbox, path: &str) -> (Self, String, telmoni::acp::Offer) {
        use telmoni::acp;
        let (send, inbox) = std::sync::mpsc::channel();
        let agent = acp::Agent::start(
            std::path::Path::new("/usr/bin/env"),
            &[
                "-i".into(),
                format!("HOME={}", sandbox.home().display()),
                format!("PATH={path}"),
                env!("CARGO_BIN_EXE_telmoni").into(),
                "acp".into(),
            ],
            &sandbox.work(),
            None,
            move |event| {
                let _ = send.send(event);
            },
        )
        .unwrap();
        let mut editor = Self {
            agent,
            inbox,
            session: String::new(),
            text: String::new(),
            preview: Vec::new(),
            tools: Vec::new(),
        };
        let started = acp::started(editor.call(acp::initialize(), None, None).unwrap()).unwrap();
        assert_eq!(started.protocol_version, acp::PROTOCOL_VERSION);
        let request = acp::protocol::NewSessionRequest::new(sandbox.work())
            .mcp_servers(vec![editor_mcp(sandbox)]);
        let opened = acp::opened(
            editor
                .call(
                    acp::protocol::ClientRequest::NewSessionRequest(request),
                    None,
                    None,
                )
                .unwrap(),
        )
        .unwrap();
        editor.session = opened.session_id.to_string();
        let (selector, models) = acp::models(opened.config_options.as_ref().unwrap()).unwrap();
        (editor, selector, models)
    }

    fn call(
        &mut self,
        request: telmoni::acp::protocol::ClientRequest,
        mut permission: Option<telmoni::acp::protocol::PermissionOptionKind>,
        mut cancel_after: Option<&str>,
    ) -> Result<telmoni::acp::Answer, telmoni::acp::RpcError> {
        use telmoni::acp::{self, Incoming, protocol};
        self.text.clear();
        self.preview.clear();
        self.tools.clear();
        let id = self.agent.request(request).unwrap();
        loop {
            match self
                .inbox
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
            {
                Incoming::Response {
                    id: answered,
                    result,
                } => {
                    assert_eq!(answered, id);
                    assert!(
                        permission.is_none(),
                        "editor received no permission request"
                    );
                    assert!(cancel_after.is_none(), "turn ended before cancellation");
                    return result;
                }
                Incoming::Update(update) => {
                    match *update {
                        protocol::SessionUpdate::AgentMessageChunk(chunk) => {
                            if let protocol::ContentBlock::Text(content) = chunk.content {
                                self.text.push_str(&content.text);
                            }
                        }
                        protocol::SessionUpdate::ToolCall(call) => {
                            self.tools.push(call.tool_call_id.to_string());
                        }
                        protocol::SessionUpdate::ToolCallUpdate(call) => {
                            self.tools.push(call.tool_call_id.to_string());
                        }
                        _ => {}
                    }
                    if cancel_after.is_some_and(|marker| self.text.contains(marker)) {
                        self.agent.notify(acp::cancel(&self.session)).unwrap();
                        cancel_after = None;
                    }
                }
                Incoming::Permission { id, request } => {
                    assert_eq!(request.session_id.to_string(), self.session);
                    self.tools.push(request.tool_call.tool_call_id.to_string());
                    for part in request.tool_call.fields.content.iter().flatten() {
                        if let protocol::ToolCallContent::Content(part) = part
                            && let protocol::ContentBlock::Text(text) = &part.content
                        {
                            self.preview.push(text.text.clone());
                        }
                    }
                    let kind = permission.take().expect("unexpected permission request");
                    let option = request
                        .options
                        .iter()
                        .find(|option| option.kind == kind)
                        .unwrap();
                    self.agent
                        .respond(&id, acp::selected(&option.option_id.to_string()))
                        .unwrap();
                }
                Incoming::SignIn(_) => {}
                Incoming::Closed => panic!("telmoni acp closed before it answered"),
            }
        }
    }

    fn choose(
        &mut self,
        selector: &str,
        model: &str,
        permission: Option<telmoni::acp::protocol::PermissionOptionKind>,
    ) -> String {
        use telmoni::acp;
        let acp::Answer::Options(options) = self
            .call(
                acp::set_option(&self.session, selector, model),
                permission,
                None,
            )
            .unwrap()
        else {
            panic!("expected the updated model selection")
        };
        acp::models(&options).unwrap().1.current
    }

    fn turn(
        &mut self,
        text: &str,
        permission: Option<telmoni::acp::protocol::PermissionOptionKind>,
        cancel_after: Option<&str>,
    ) -> telmoni::acp::protocol::StopReason {
        use telmoni::acp;
        let acp::Answer::Turn(turn) = self
            .call(acp::prompt(&self.session, [text]), permission, cancel_after)
            .unwrap()
        else {
            panic!("expected the end of the turn")
        };
        turn.stop_reason
    }
}

#[cfg(unix)]
fn two_editor_agents(sandbox: &Sandbox) -> String {
    let path = added_agent(sandbox, &support::editor_agent("Primary"));
    let other = sandbox.root.join("other");
    support::plant_agent(&other, &support::editor_agent("Other"));
    let added = sandbox.run(
        &[
            "agent",
            "add",
            "other",
            "--command",
            other.to_str().unwrap(),
        ],
        &[("PATH", &path)],
    );
    assert!(added.status.success(), "{}", stderr(&added));
    path
}

#[cfg(unix)]
fn offered_model<'a>(models: &'a telmoni::acp::Offer, name: &str) -> &'a str {
    models
        .choices
        .iter()
        .find(|choice| choice.name.contains(name))
        .unwrap_or_else(|| panic!("missing {name} in {models:?}"))
        .id
        .as_str()
}

/// One editor session keeps both agents' sessions through model changes and approved handovers.
#[cfg(unix)]
#[test]
fn acp_model_picker_changes_agents_in_one_editor_session() {
    use telmoni::acp::protocol::{
        PermissionOptionKind::{AllowOnce, RejectOnce},
        StopReason::EndTurn,
    };
    let sandbox = Sandbox::new();
    let path = two_editor_agents(&sandbox);
    let (mut editor, selector, models) = AcpEditor::open(&sandbox, &path);
    let primary_fast = offered_model(&models, "Primary Fast");
    let primary_slow = offered_model(&models, "Primary Slow");
    let other_fast = offered_model(&models, "Other Fast");
    let other_unavailable = offered_model(&models, "Other Unavailable");
    assert_ne!(primary_fast, other_fast);
    assert_eq!(models.current, primary_fast);
    assert_eq!(editor.turn("first task", None, None), EndTurn);
    assert!(editor.text.contains("Primary first"), "{}", editor.text);
    assert_eq!(
        editor.turn("ask permission", Some(AllowOnce), None),
        EndTurn
    );
    let [primary_tool, asked, completed] = editor.tools.as_slice() else {
        panic!("{:?}", editor.tools)
    };
    assert_eq!(primary_tool, asked);
    assert_eq!(primary_tool, completed);
    let primary_tool = primary_tool.clone();
    assert_eq!(editor.choose(&selector, primary_slow, None), primary_slow);
    assert_eq!(
        editor.choose(&selector, other_fast, Some(RejectOnce)),
        primary_slow
    );
    assert_eq!(editor.turn("still here", None, None), EndTurn);
    assert!(
        editor.text.contains("Primary continuing"),
        "{}",
        editor.text
    );
    let other_prompts = sandbox.work().join("Other.prompts");
    assert!(!other_prompts.exists());
    let refused = editor.call(
        telmoni::acp::set_option(&editor.session, &selector, other_unavailable),
        Some(AllowOnce),
        None,
    );
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(editor.turn("stay after failed switch", None, None), EndTurn);
    assert!(
        editor.text.contains("Primary continuing"),
        "{}",
        editor.text
    );
    assert_eq!(
        editor.choose(&selector, other_fast, Some(AllowOnce)),
        other_fast
    );
    assert!(!other_prompts.exists());
    let preview = editor.preview.clone();
    assert!(
        preview.iter().any(|text| text.contains("first task")),
        "{preview:?}"
    );
    assert_eq!(editor.turn("take over", None, None), EndTurn);
    assert!(editor.text.contains("Other first"), "{}", editor.text);
    let received = std::fs::read_to_string(other_prompts).unwrap();
    let call: serde_json::Value = serde_json::from_str(&received).unwrap();
    let blocks = call["params"]["prompt"].as_array().unwrap();
    let delivered: Vec<_> = blocks
        .iter()
        .map(|block| block["text"].as_str().unwrap())
        .collect();
    let mut expected = preview.iter().map(String::as_str).collect::<Vec<_>>();
    expected.push("take over");
    assert_eq!(delivered, expected);
    assert_eq!(
        editor.turn("ask permission", Some(AllowOnce), None),
        EndTurn
    );
    let [other_tool, asked, completed] = editor.tools.as_slice() else {
        panic!("{:?}", editor.tools)
    };
    assert_eq!(other_tool, asked);
    assert_eq!(other_tool, completed);
    assert_ne!(primary_tool, *other_tool);
    assert_eq!(
        editor.choose(&selector, primary_slow, Some(AllowOnce)),
        primary_slow
    );
    assert_eq!(editor.turn("back again", None, None), EndTurn);
    assert!(
        editor.text.contains("Primary continuing"),
        "{}",
        editor.text
    );
    for name in ["Primary", "Other"] {
        let raw = std::fs::read(sandbox.work().join(format!("{name}.session"))).unwrap();
        let message: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        let opened: telmoni::acp::protocol::NewSessionRequest =
            serde_json::from_value(message["params"].clone()).unwrap();
        assert_eq!(opened.mcp_servers, vec![editor_mcp(&sandbox)]);
    }
}

/// Losing the selected agent leaves the editor open and requires consent to reuse or restart a peer.
#[cfg(unix)]
#[test]
fn acp_recovers_a_stopped_agent_in_the_same_editor_thread() {
    use telmoni::acp::{
        self, Incoming,
        protocol::{PermissionOptionKind::AllowOnce, SessionUpdate, StopReason::EndTurn},
    };
    let sandbox = Sandbox::new();
    let path = two_editor_agents(&sandbox);
    let (mut editor, selector, models) = AcpEditor::open(&sandbox, &path);
    let other = offered_model(&models, "Other Fast");
    assert_eq!(editor.turn("primary assignment", None, None), EndTurn);
    assert_eq!(editor.choose(&selector, other, Some(AllowOnce)), other);
    assert_eq!(editor.turn("other assignment", None, None), EndTurn);
    assert!(editor.text.contains("Other first"), "{}", editor.text);

    let read = |name: &str| std::fs::read_to_string(sandbox.work().join(name)).unwrap();
    let first_pid = read("Primary.pids");
    let first_prompts = read("Primary.prompts");
    let second_pid = read("Other.pids");
    let second_prompts = read("Other.prompts");
    let pid = nix::unistd::Pid::from_raw(second_pid.trim().parse().unwrap());
    nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).unwrap();

    let models = loop {
        match editor
            .inbox
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap()
        {
            Incoming::Update(update) => {
                if let SessionUpdate::ConfigOptionUpdate(options) = *update {
                    let (_, models) = acp::models(&options.config_options).unwrap();
                    if models.current != other {
                        break models;
                    }
                }
            }
            unexpected => {
                panic!("unexpected event after the selected agent exited: {unexpected:?}")
            }
        }
    };
    let first = offered_model(&models, "Primary Fast");
    let other = offered_model(&models, "Other Fast");
    assert_ne!(models.current, first);
    assert_ne!(models.current, other);
    assert!(
        editor
            .call(acp::prompt(&editor.session, ["unrouted"]), None, None)
            .is_err()
    );
    assert_eq!(read("Primary.prompts"), first_prompts);
    assert_eq!(read("Other.prompts"), second_prompts);

    assert_eq!(editor.choose(&selector, first, Some(AllowOnce)), first);
    assert!(
        editor
            .preview
            .iter()
            .any(|block| block.contains("other assignment") && block.contains("Other first")),
        "{:?}",
        editor.preview
    );
    assert_eq!(read("Primary.prompts"), first_prompts);
    assert_eq!(editor.turn("recover on primary", None, None), EndTurn);
    assert!(
        editor.text.contains("Primary continuing"),
        "{}",
        editor.text
    );
    assert_eq!(read("Primary.pids"), first_pid);

    assert_eq!(editor.choose(&selector, other, Some(AllowOnce)), other);
    assert!(
        editor
            .preview
            .iter()
            .any(|block| block.contains("primary assignment")
                && block.contains("recover on primary")),
        "{:?}",
        editor.preview
    );
    assert_eq!(read("Other.prompts"), second_prompts);
    assert_eq!(editor.turn("start freshly", None, None), EndTurn);
    assert!(editor.text.contains("Other first"), "{}", editor.text);
    let pids = read("Other.pids");
    let pids: Vec<_> = pids.lines().collect();
    assert_eq!(pids.len(), 2);
    assert_ne!(pids[0], pids[1]);
}

/// An editor disconnect preserves streamed text and the uncertain delivery of an in-flight handover.
#[cfg(unix)]
#[test]
fn acp_records_an_interrupted_handover_when_the_editor_disconnects() {
    use telmoni::acp::{
        self, Incoming,
        protocol::{
            ContentBlock, PermissionOptionKind::AllowOnce, SessionUpdate, StopReason::EndTurn,
        },
    };
    let sandbox = Sandbox::new();
    let path = two_editor_agents(&sandbox);
    let (mut editor, selector, models) = AcpEditor::open(&sandbox, &path);
    let other = offered_model(&models, "Other Fast");
    assert_eq!(editor.turn("work to hand over", None, None), EndTurn);
    assert_eq!(editor.choose(&selector, other, Some(AllowOnce)), other);
    editor
        .agent
        .request(acp::prompt(&editor.session, ["wait here"]))
        .unwrap();
    loop {
        let event = editor
            .inbox
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let Incoming::Update(update) = event else {
            panic!("turn ended before the partial reply: {event:?}")
        };
        if let SessionUpdate::AgentMessageChunk(chunk) = *update
            && let ContentBlock::Text(part) = chunk.content
            && part.text == "Ready for cancel"
        {
            break;
        }
    }
    editor.agent.stop();
    let records: Vec<_> = std::fs::read_dir(sandbox.telmoni_dir().join("chats"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    let [record] = records.as_slice() else {
        panic!("{records:?}")
    };
    let raw = std::fs::read_to_string(record).unwrap();
    let rows: Vec<serde_json::Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let reply = rows
        .iter()
        .find(|row| row["by"] == "other" && row["text"] == "Ready for cancel")
        .unwrap_or_else(|| panic!("{raw}"));
    assert_eq!(reply["stopped"], "cancelled", "{raw}");
    let last_stage = rows.iter().rev().find_map(|row| row.get("stage")).unwrap();
    assert_eq!(last_stage, "sending", "{raw}");
}

/// A tool approval and cancellation travel both ways; an idle cancellation leaves the next turn usable.
#[cfg(unix)]
#[test]
fn acp_editor_permissions_and_cancellation_reach_the_active_agent() {
    use telmoni::acp::{
        self,
        protocol::{PermissionOptionKind::AllowOnce, StopReason},
    };
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &support::editor_agent("Primary"));
    let (mut editor, _, _) = AcpEditor::open(&sandbox, &path);
    assert_eq!(
        editor.turn("ask permission", Some(AllowOnce), None),
        StopReason::EndTurn
    );
    assert!(
        editor.text.contains("Permission received"),
        "{}",
        editor.text
    );
    assert_eq!(
        editor.turn("wait here", None, Some("Ready for cancel")),
        StopReason::Cancelled
    );
    editor.agent.notify(acp::cancel(&editor.session)).unwrap();
    assert_eq!(
        editor.turn("still available", None, None),
        StopReason::EndTurn
    );
    assert!(editor.text.contains("Primary first"), "{}", editor.text);
}

/// Two live editor threads can prompt, close and disconnect independently in one ACP connection.
#[cfg(unix)]
#[test]
fn acp_keeps_concurrent_editor_sessions_and_their_records_separate() {
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &support::editor_agent("Primary"));
    let mut child = Ended(
        sandbox
            .command(&["acp"], &[("PATH", &path)])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut input = child.0.stdin.take().unwrap();
    let stdout = child.0.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let message = serde_json::from_str(&line.unwrap()).unwrap();
            if tx.send(message).is_err() {
                return;
            }
        }
    });
    let mut send = |id: Option<u64>, method: &str, params: Value| {
        let mut message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        if let Some(id) = id {
            message["id"] = json!(id);
        }
        writeln!(input, "{message}").unwrap();
        input.flush().unwrap();
    };
    let receive = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let response = |id: u64, session: &str| {
        let mut text = String::new();
        loop {
            let m = receive();
            if m["id"] == id {
                assert!(m.get("result").is_some(), "{m}");
                return (m["result"].clone(), text);
            }
            assert_eq!(m["method"], "session/update", "{m}");
            assert_eq!(m["params"]["sessionId"], session, "{m}");
            if let Some(chunk) = m["params"]["update"]["content"]["text"].as_str() {
                text.push_str(chunk);
            }
        }
    };
    send(
        Some(1),
        "initialize",
        json!({"protocolVersion": 1, "clientCapabilities": {}}),
    );
    let (started, _) = response(1, "");
    assert!(
        started["agentCapabilities"]["sessionCapabilities"]["close"].is_object(),
        "{started}"
    );
    for id in [2, 3] {
        send(
            Some(id),
            "session/new",
            json!({"cwd": sandbox.work(), "mcpServers": []}),
        );
    }
    let mut sessions = [String::new(), String::new()];
    for _ in 0..2 {
        let opened = receive();
        let index = match opened["id"].as_u64() {
            Some(2) => 0,
            Some(3) => 1,
            _ => panic!("{opened}"),
        };
        sessions[index] = opened["result"]["sessionId"].as_str().unwrap().to_owned();
    }
    let [first, second] = &sessions;
    assert!(!first.is_empty() && !second.is_empty());
    assert_ne!(first, second);
    let prompt = |session: &str, text: &str| json!({"sessionId": session, "prompt": [{"type": "text", "text":text}]});
    send(Some(4), "session/prompt", prompt(first, "wait here"));
    loop {
        let m = receive();
        assert_eq!(m["params"]["sessionId"], *first, "{m}");
        if m["params"]["update"]["content"]["text"] == "Ready for cancel" {
            break;
        }
    }
    send(
        Some(5),
        "session/prompt",
        prompt(second, "second thread only"),
    );
    let (completed, text) = response(5, second);
    assert_eq!(completed["stopReason"], "end_turn");
    assert!(text.contains("Primary first"), "{text}");
    send(Some(6), "session/close", json!({"sessionId": second}));
    response(6, second);
    send(None, "session/cancel", json!({"sessionId": first}));
    assert_eq!(response(4, first).0["stopReason"], "cancelled");
    send(
        Some(7),
        "session/prompt",
        prompt(first, "first thread only"),
    );
    let (completed, text) = response(7, first);
    assert_eq!(completed["stopReason"], "end_turn");
    assert!(text.contains("Primary first"), "{text}");
    drop(input);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "editor EOF did not stop telmoni acp"
        );
        std::thread::yield_now();
    }
    let processes = std::fs::read_to_string(sandbox.work().join("Primary.pids")).unwrap();
    assert_eq!(processes.lines().count(), 2);
    for process in processes.lines() {
        let pid = nix::unistd::Pid::from_raw(process.parse().unwrap());
        assert_eq!(
            nix::sys::signal::kill(pid, None),
            Err(nix::errno::Errno::ESRCH)
        );
    }
    let records: Vec<_> = std::fs::read_dir(sandbox.telmoni_dir().join("chats"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    for (needle, other) in [
        ("first thread only", "second thread only"),
        ("second thread only", "first thread only"),
    ] {
        let record = records
            .iter()
            .find(|record| record.contains(needle))
            .unwrap();
        assert!(!record.contains(other), "{record}");
    }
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

// An agent no scan finds is added by naming its command: it is listed as
// the person's own, chatted with, and gone from the file when removed. A
// path that is relative or runs nothing, and an id that is no slug, are
// refused.
#[cfg(unix)]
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

// `agent list` asks each agent what it can do, in the configuration
// directory and not the working one: its sign-in, with the step that fixes
// a signed-out one, and its models and modes; `--json` says the same for a
// script. The account an agent names is shown nowhere.
#[cfg(unix)]
#[test]
fn agent_list_says_what_each_agent_can_do() {
    use support::{asked, offering};
    let sandbox = Sandbox::new();
    let models = offering("sol", &[("sol", "Sol"), ("astra", "Astra")]);
    let mut steps = vec![support::shell("pwd > \"$HOME/asked-in\"")];
    steps.extend(asked("unauthenticated", models));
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
            "      sign in with: codex login\n\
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

    // With none added, JSON is still an object, never prose.
    let empty = Sandbox::new().run(&["agent", "list", "--json"], &[]);
    assert_eq!(stdout(&empty).trim(), "{\n  \"agents\": []\n}");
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

/// A real terminal edits and recalls the submitted message and returns to its original mode.
#[cfg(unix)]
#[test]
fn arrow_keys_edit_the_draft_and_recall_the_last_message() {
    use support::{Step, chunk, done, expect, opening};

    let sandbox = Sandbox::new();
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"abc""#),
        chunk("first accepted"),
        done(3, "end_turn"),
        expect(r#""text":"abc!""#),
        chunk("second accepted"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    terminal.until(b"> ");
    terminal.keys(b"ac\x1b[Db\r");
    terminal.until(b"first accepted");
    terminal.keys(b"\x1b[A\x1b[D\x1b[C!\r");
    terminal.until(b"second accepted");
    terminal.keys(b"\x04");
    terminal.ended();
}

/// A real terminal lists what a `/` draft could become, Tab writes one, and an interrupt clears the list.
#[cfg(unix)]
#[test]
fn a_slash_lists_names_tab_writes_one_and_an_interrupt_clears_the_list() {
    use serde_json::json;
    use support::{Step, expect_all, offering, opening_offering, update};

    let sandbox = Sandbox::new();
    let models = [("alpha", "Alpha"), ("beta", "Beta Two")];
    let mut steps = opening_offering(offering("alpha", &models));
    let opened = steps.pop().unwrap();
    steps.extend([
        update(
            "available_commands_update",
            json!({ "availableCommands": [{ "name": "summarize", "description": "Sum it up" }] }),
        ),
        opened,
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"beta""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("beta", &models) } })),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    terminal.until(b"> ");
    // The agent's models are known once a line has been taken.
    terminal.keys(b"/runs\r");
    terminal.until(b"Writer");
    terminal.keys(b"/be");
    terminal.until("> /be\r\n  /beta-two  Fake · Beta Two".as_bytes());
    terminal.keys(b"\t");
    terminal.until("> /beta-two\r\n* /beta-two  Fake · Beta Two".as_bytes());
    terminal.keys(b"\r");
    terminal.until(b"(model: Beta Two)");
    terminal.keys(b"/su");
    terminal.until("> /su\r\n  /summarize  Fake · Sum it up".as_bytes());
    // Interrupted with nothing running, the chat ends: its one listed row is cleared first.
    terminal.keys(b"\x03");
    terminal.until(b"\x1b[1A\r\x1b[J");
    terminal.ended();
}

/// At a real terminal `/quit` ends the chat well, the terminal left in the mode it was found in.
#[cfg(unix)]
#[test]
fn quit_typed_at_a_terminal_ends_the_chat() {
    let sandbox = Sandbox::new();
    let path = added_agent(&sandbox, &hello_agent());
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    terminal.until(b"> ");
    terminal.keys(b"hello\r");
    terminal.until(b"hi there");
    terminal.keys(b"/quit\r");
    terminal.ended();
}

/// On a real terminal the board takes the whole screen and reads each key as it is pressed;
/// what the chat says meanwhile waits, and `q` gives the screen back with it, the terminal
/// left in the mode it was found in.
#[cfg(unix)]
#[test]
fn the_board_takes_the_screen_and_q_gives_it_back() {
    use serde_json::json;
    use support::{Step, chunk, done, expect, opening, shell, update};

    let sandbox = Sandbox::new();
    let release = sandbox.root.join("release");
    support::fifo(&release);
    let mut steps = opening();
    steps.extend([
        expect(r#""text":"hello""#),
        update(
            "plan",
            json!({ "entries": [{ "content": "say hi", "priority": "medium", "status": "in_progress" }] }),
        ),
        shell(&format!("/bin/cat '{}' >/dev/null", release.display())),
        chunk("hi there"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    // Lines typed while the agent starts wait for its first turn to end,
    // which here waits for the board.
    terminal.until(b"Fake 1.0");
    terminal.until(b"> ");
    terminal.keys(b"hello\r");
    terminal.until(b"> ");
    terminal.keys(b"/board\r");
    // A screen of its own, the cursor hidden.
    terminal.until(b"\x1b[?1049h\x1b[?25l");
    let taken = terminal.written.borrow().1;
    terminal.until("> Writer · Fake · working  hello".as_bytes());
    terminal.until(b"plan: 0 of 1 done, now: say hi");
    std::fs::write(&release, b"go\n").unwrap();
    terminal.until("> Writer · Fake · idle".as_bytes());
    {
        let (written, shown) = &*terminal.written.borrow();
        let board = String::from_utf8_lossy(&written[taken..*shown]);
        assert!(!board.contains("hi there"), "{board:?}");
    }
    terminal.keys(b"\r");
    terminal.until("Writer · Fake · Up and Down scroll · q goes back to the list".as_bytes());
    terminal.until(b"> hello");
    terminal.until(b"hi there");
    terminal.keys(b"q");
    terminal.until("> Writer · Fake · idle".as_bytes());
    terminal.keys(b"q");
    // The chat's screen comes back as it was, and then what was said meanwhile.
    terminal.until(b"\x1b[?25h\x1b[?1049l");
    terminal.until(b"hi there");
    terminal.until(b"> ");
    // The chat takes lines again.
    terminal.keys(b"/runs\r");
    terminal.until("Writer · Fake · idle".as_bytes());
    terminal.until(b"> ");
    terminal.keys(b"/quit\r");
    terminal.ended();
}

/// A prompt the chat itself stops waiting at leaves a real terminal unless something was typed at it.
#[cfg(unix)]
#[test]
fn a_prompt_left_behind_stays_drawn_only_with_what_was_typed_at_it() {
    use serde_json::json;
    use support::{Step, done, expect, opening, shell};

    let sandbox = Sandbox::new();
    let release = sandbox.root.join("release");
    support::fifo(&release);
    // A turn that asks, and ends with its question open once the test lets it.
    let asking = |message: &str, id: u64| {
        [
            expect(&format!(r#""text":"{message}""#)),
            Step::Send(
                json!({ "jsonrpc": "2.0", "id": message, "method": "session/request_permission",
                "params": { "sessionId": "s1", "toolCall": { "toolCallId": message, "title": "rm -rf build" },
                    "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }] } }),
            ),
            shell(&format!("/bin/cat '{}' >/dev/null", release.display())),
            done(id, "end_turn"),
            expect(r#""outcome":"cancelled""#),
        ]
    };
    let mut steps = opening();
    steps.extend(asking("hello", 3));
    steps.extend(asking("again", 4));
    steps.push(Step::UntilInputCloses);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    // The agent's name is drawn when it starts, before the first line or after.
    terminal.until(b"Fake 1.0");
    terminal.until(b"> ");
    terminal.keys(b"hello\r");
    terminal.until(b"choice? ");
    std::fs::write(&release, b"go\n").unwrap();
    terminal.until(b"> ");
    terminal.keys(b"again\r");
    terminal.until(b"choice? ");
    terminal.keys(b"x");
    terminal.until(b"x");
    std::fs::write(&release, b"go\n").unwrap();
    terminal.until(b"> ");
    // The one an interrupt is typed at stays, as the person left it.
    terminal.keys(b"\x03");
    assert_eq!(
        drawn(&terminal.ended()),
        [
            "Fake 1.0",
            "> hello",
            "? rm -rf build",
            "  1) Allow",
            "> again",
            "? rm -rf build",
            "  1) Allow",
            "choice? x",
            ">"
        ]
    );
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
    // No file may pass one block: a write beyond it fails, its signal ignored.
    let mut child = Command::new("/bin/sh")
        .args(["-c", "trap '' XFSZ; ulimit -f 1; exec \"$0\" chat"])
        .arg(env!("CARGO_BIN_EXE_telmoni"))
        .current_dir(sandbox.work())
        .env_clear()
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

// `check` has the one agent added, or the one named, check the uncommitted
// changes, and its exit status says how that went: with no agent, outside a
// Git working tree or with a name that is nobody's it fails; with nothing
// to check it succeeds; and with nobody at a terminal to say yes it starts
// no agent and says the change was not checked.
#[cfg(unix)]
#[test]
fn check_ends_with_how_it_went_and_starts_no_agent_unasked() {
    let sandbox = Sandbox::new();
    let failed = |args: &[&str], path: &str, why: &str| {
        let out = sandbox.run(args, &[("PATH", path)]);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert_eq!(stdout(&out), "", "{args:?}");
        assert!(stderr(&out).contains(why), "{args:?}: {}", stderr(&out));
    };
    failed(&["check"], "", "no agent to check with");

    // An agent that leaves a mark if it is ever started.
    let started = sandbox.root.join("started");
    let mark = support::shell(&format!("echo started >'{}'", started.display()));
    let path = added_agent(&sandbox, &[mark]);
    failed(
        &["check"],
        &path,
        "the files here could not be read for a check: this folder is not in a Git working tree",
    );

    says_two_uncommitted(&sandbox);
    git(&sandbox, &["commit", "--quiet", "-am", "second"]);
    let unchanged = sandbox.run(&["check"], &[("PATH", &path)]);
    assert_eq!(unchanged.status.code(), Some(0), "{}", stderr(&unchanged));
    assert_eq!(
        stdout(&unchanged),
        "Nothing to check: the files here are as the last commit has them\n"
    );
    assert_eq!(stderr(&unchanged), "");

    std::fs::write(sandbox.work().join("a.txt"), "three\n").unwrap();
    let unasked = "(not checked: a check starts on a yes at a terminal, where what the agent \
                   would be sent is shown first)\n";
    let piped = typed(&sandbox, &["check"], &path, b"yes\n");
    assert_eq!(piped.status.code(), Some(5));
    assert_eq!(
        (stdout(&piped).as_str(), stderr(&piped).as_str()),
        ("", unasked)
    );

    failed(
        &["check", "--with", "goose"],
        &path,
        "`goose` names no one agent you added: telmoni agent list shows them",
    );
    let agent = sandbox.root.join("bin").join("opencode");
    let second = sandbox.run(
        &["agent", "add", "mine", "--command", agent.to_str().unwrap()],
        &[("PATH", &path)],
    );
    assert!(second.status.success(), "{}", stderr(&second));
    failed(
        &["check"],
        &path,
        "name the agent that checks, as telmoni check --with <ID>: opencode, mine",
    );
    for named in ["mine", "opencode"] {
        let out = sandbox.run(&["check", "--with", named], &[("PATH", &path)]);
        assert_eq!(out.status.code(), Some(5), "{named}");
        assert_eq!(stderr(&out), unasked, "{named}");
    }

    // A command line that is not understood ends as it does for any command.
    let mistyped = sandbox.run(&["check", "--wiht", "mine"], &[("PATH", &path)]);
    assert_eq!(mistyped.status.code(), Some(2));
    assert!(!started.exists());

    let help = sandbox.run(&["check", "--help"], &[]);
    assert!(
        stdout(&help).contains(
            "Exit status: 0 nothing found, 3 findings, 5 the change was not checked, 1 any \
             other failure.\n"
        ),
        "{}",
        stdout(&help)
    );
}

// At a terminal `check` shows what the agent would be sent and starts it on
// a yes, in the copy a review reads: the agent finds its files there, none
// that may hold a secret, and what it writes there stays there; what it
// found is printed with the lines it names, and the command ends with 3.
#[cfg(target_os = "linux")]
#[test]
fn check_at_a_terminal_starts_the_agent_in_a_copy_on_a_yes() {
    use support::{Step, chunk, done, opening, shell};
    let sandbox = Sandbox::new();
    says_two_uncommitted(&sandbox);
    let mut steps = vec![
        shell(r#"case "$PWD" in /tmp/telmoni-review-*/tree) ;; *) exit 21 ;; esac"#),
        shell(r#"[ "$(/usr/bin/cat a.txt)" = two ] || exit 22"#),
        shell("[ ! -e .env ] || exit 23"),
        shell("(: >new) || exit 24"),
    ];
    steps.extend(opening());
    steps.extend([
        shell("IFS= read -r line || exit 7"),
        chunk("FINDING 1: a.txt:1: says two (sure)\nCHECK: findings\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::running(&sandbox, &["check"], &path);
    terminal.until(b"Check with opencode");
    terminal.until(b"  | +two");
    terminal.until(b"? Start this check?");
    // A yes typed before the question could be read is asked for again.
    loop {
        terminal.keys(b"yes\n");
        let starting: &[u8] = b"(check \xc2\xb7 opencode \xc2\xb7 starting)";
        if terminal.until_one_of(&[starting, b"answer it again)"]) == 0 {
            break;
        }
    }
    let (status, written) = terminal.ended_with();
    let written = String::from_utf8_lossy(&written).replace("\r\n", "\n");
    let (_, after) = written.rsplit_once("starting)\n").unwrap();
    assert!(!written.contains("synthetic-value"), "{written}");
    assert_eq!(
        after,
        "(check · opencode · model unreported · working)\n\
         [opencode · model unreported · check · finished]\n\
         \x20 | FINDING 1: a.txt:1: says two (sure)\n\
         \x20 | CHECK: findings\n\
         Finding 1: a.txt, around line 1, as the checker read it:\n\
         \x20 |    1  two\n\
         Check by opencode · model unreported: 1 finding in what differs from the last \
         commit (1 file)\n"
    );
    assert_eq!(status, Some(3));
    assert_eq!(
        std::fs::read_to_string(sandbox.work().join("a.txt")).unwrap(),
        "two\n"
    );
    assert!(!sandbox.work().join("new").exists());
}

// At a terminal a run starts on a yes in a clone of its own: its agent
// finds the folder's files there, uncommitted changes included and none
// that may hold a secret. What it made comes into the developer's folder
// only once they keep it, on a yes.
#[cfg(target_os = "linux")]
#[test]
fn a_run_at_a_terminal_works_in_a_clone_and_is_kept_on_a_yes() {
    use support::{Step, chunk, done, opening, shell};
    let sandbox = Sandbox::new();
    says_two_uncommitted(&sandbox);
    // One stand-in is both the writer and the run's agent, in its clone.
    let mut steps = vec![shell(r#"if [ "${PWD#*.runs/}" != "$PWD" ]; then"#)];
    steps.extend([
        shell(r#"[ "$(/usr/bin/cat a.txt)" = two ] || exit 22"#),
        shell("[ ! -e .env ] || exit 23"),
    ]);
    steps.extend(opening());
    steps.extend([
        shell("IFS= read -r line || exit 7"),
        shell("printf 'made\\n' >made.txt || exit 25"),
        chunk("made it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
        shell("else"),
    ]);
    steps.extend(opening());
    steps.extend([Step::UntilInputCloses, shell("fi")]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    terminal.until(b"> ");
    terminal.keys(b"/run opencode = make it\r");
    terminal.until(b"Start this run?");
    // The preview can be printed while the editor still reads a chat message.
    let answer = |terminal: &mut OnATerminal, done: &[u8]| {
        terminal.until(b"yes or no? ");
        loop {
            terminal.keys(b"yes\r");
            if terminal.until_one_of(&[done, b"answer it again)"]) == 0 {
                break;
            }
        }
    };
    answer(&mut terminal, b"starting, from the files as they are now)");
    // Its turn is drawn whole once it ends, with what it changed.
    terminal.until("[Fake · run #1 · finished]".as_bytes());
    terminal.until(b"  | made it");
    terminal.until(b"(run #1 changed 1 file in its copy: added made.txt)");
    assert!(!sandbox.work().join("made.txt").exists());
    terminal.keys(b"/keep 1\r");
    terminal.until(b"? Keep this file?");
    answer(&mut terminal, b"(/undo takes that back");
    terminal.keys(b"/quit\r");
    let written = String::from_utf8_lossy(&terminal.ended()).into_owned();
    assert!(!written.contains("synthetic-value"), "{written}");
    let made = std::fs::read_to_string(sandbox.work().join("made.txt")).ok();
    assert_eq!(made.as_deref(), Some("made\n"));
    let read = |file: &str| std::fs::read_to_string(sandbox.work().join(file)).unwrap();
    assert_eq!(read("a.txt"), "two\n");
    assert_eq!(read(".env"), "KEY=synthetic-value\n");
}

// `eval list` lists the evaluations held in the working directory, newest
// first, and `eval show` one of them, from the record beside the chats:
// another folder's are not listed, what a record holds is printed plainly,
// and a chat since forgotten is not offered to be reopened.
#[cfg(unix)]
#[test]
fn eval_lists_and_shows_this_folders_evaluations() {
    use serde_json::json;
    let sandbox = Sandbox::new();
    let none = sandbox.run(&["eval", "list"], &[]);
    assert!(none.status.success(), "{}", stderr(&none));
    assert_eq!(
        stdout(&none),
        "No evaluations held in this folder yet: telmoni eval \"<task>\" --models a,b starts \
         one\n"
    );
    let missing = sandbox.run(&["eval", "show", "1"], &[]);
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(
        stderr(&missing),
        "this folder holds no evaluation #1: telmoni eval list lists them\n"
    );

    let work = std::fs::canonicalize(sandbox.work()).unwrap();
    let work = work.to_str().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // Another folder's, first in the file and under the same number, and
    // one numbered as no evaluation here is.
    let rows = [
        json!({ "evaluation": 1, "cwd": "/elsewhere", "at": now, "chat": "x",
            "task": "another folder's", "runs": [] }),
        json!({ "evaluation": 1, "cwd": work, "at": now - 7_200, "chat": "one",
            "task": "make it\nwell", "base": "b", "test": "make test", "runs": [
                { "run": 1, "agent": "runner", "model": "small", "by": "Runner · Small" },
                { "run": 2, "agent": "runner", "model": "large", "by": "Runner · Large" },
            ] }),
        json!({ "evaluation": 3, "cwd": "/elsewhere", "at": now, "chat": "x",
            "task": "another folder's third", "runs": [] }),
        json!({ "evaluation": 1, "cwd": work,
            "before": { "passed": false, "ended": "failed (exit 1)", "took": 3 } }),
        json!({ "evaluation": 1, "cwd": work, "run": 1, "by": "Runner · Small",
            "state": "finished", "tests": { "passed": true, "ended": "passed", "took": 2 },
            "files": 1, "added": 4, "removed": 1, "worked": 65, "tokens": 1200, "requests": 1,
            "result": "r" }),
        json!({ "evaluation": 1, "cwd": work, "run": 2, "by": "Runner · Large",
            "state": "failed (its agent ended)", "tests": null, "files": null, "added": null,
            "removed": null, "worked": 5, "tokens": null, "requests": 0, "result": null }),
        json!({ "evaluation": 1, "cwd": work, "kept": 1 }),
        json!({ "evaluation": 2, "cwd": work, "at": now - 30, "chat": "two",
            "task": "paint \u{1b}[31mevery\u{1b}[0m wall of the house, and then each of its \
                     doors and windows too",
            "runs": [{ "run": 3, "by": "Fake" }] }),
    ];
    let chats = sandbox.telmoni_dir().join("chats");
    std::fs::create_dir_all(chats.join("one.runs").join("1")).unwrap();
    std::fs::write(chats.join("one.jsonl"), "").unwrap();
    let record: String = rows.iter().map(|row| format!("{row}\n")).collect();
    std::fs::write(sandbox.telmoni_dir().join("evaluations.jsonl"), record).unwrap();

    let listed = sandbox.run(&["eval", "list"], &[]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    assert_eq!(
        stdout(&listed),
        "Evaluations held in this folder, newest first\n\
         \x20 #2  just now  undecided  paint [31mevery[0m wall of the house, and then each \
         of its d…\n\
         \x20 #1  2h ago  kept #1 (Runner · Small)  make it well\n\
         telmoni eval show <NUMBER> shows one\n"
    );
    let shown = sandbox.run(&["eval", "show", "1"], &[]);
    assert!(shown.status.success(), "{}", stderr(&shown));
    assert_eq!(
        stdout(&shown),
        "Evaluation #1, 2h ago\n\
         Task:\n\
         \x20 | make it\n\
         \x20 | well\n\
         Chat: one (telmoni resume one reopens it)\n\
         Tests: make test\n\
         \x20 before it began: tests failed (exit 1) (3s)\n\
         \x20 #1 · Runner · Small · finished\n\
         \x20   tests passed, failing before (2s) · changed 1 file, +4 -1 · worked 1m 05s · \
         1.2k tokens · 1 permission request\n\
         \x20   its copy is kept: /diff 1 in that chat shows it, /discard 1 deletes it\n\
         \x20 #2 · Runner · Large · failed (its agent ended)\n\
         \x20   not tested · what it changed was not read · worked 5s · no use reported · 0 \
         permission requests\n\
         Choice: kept #1 (Runner · Small)\n"
    );
    let shown = sandbox.run(&["eval", "show", "2"], &[]);
    assert!(shown.status.success(), "{}", stderr(&shown));
    assert_eq!(
        stdout(&shown),
        "Evaluation #2, just now\n\
         Task:\n\
         \x20 | paint [31mevery[0m wall of the house, and then each of its doors and windows \
         too\n\
         Chat: two, since forgotten\n\
         Tests: none named\n\
         \x20 #3 · Fake · not compared yet\n\
         Choice: undecided\n"
    );
    let missing = sandbox.run(&["eval", "show", "3"], &[]);
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(
        stderr(&missing),
        "this folder holds no evaluation #3: telmoni eval list lists them\n"
    );
}

// An evaluation is asked for with its task and the agents or models to try,
// between commas; and only at an interactive terminal, where it is shown for
// a yes before anything starts.
#[cfg(unix)]
#[test]
fn eval_names_its_task_and_models_and_needs_a_terminal() {
    let sandbox = Sandbox::new();
    let named = "name the task and the agents or models to try: telmoni eval \"<task>\" \
                 --models a,b\n";
    for args in [
        &["eval", "make it"][..],
        &["eval", "--models", "a,b"],
        &["eval", " ", "--models", "a,b"],
    ] {
        let refused = sandbox.run(args, &[]);
        assert_eq!(refused.status.code(), Some(1), "{args:?}");
        assert_eq!(stderr(&refused), named, "{args:?}");
    }
    let refused = sandbox.run(&["eval", "make it", "--models", "a, b"], &[]);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        stderr(&refused),
        "--models takes agents or models between commas, with no spaces: --models a,b\n"
    );
    let refused = sandbox.run(&["eval", "make it", "--models", "a,b"], &[]);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        stderr(&refused),
        "this asks for a yes before anything starts: run it at an interactive terminal\n"
    );
    assert!(stdout(&refused).is_empty());
    assert!(!sandbox.telmoni_dir().join("chats").exists());
    let help = sandbox.run(&["eval", "--help"], &[]);
    assert!(help.status.success());
    for part in [
        "Usage: telmoni eval [OPTIONS] [TASK]\n       telmoni eval <COMMAND>\n",
        "  list  List the evaluations held in this folder, newest first\n",
        "--models <NAMES>  The agents or models to try, between commas, as /model names them\n",
    ] {
        assert!(stdout(&help).contains(part), "{}", stdout(&help));
    }
}

// `eval` at a terminal begins a chat with the evaluation asked for, and on
// a yes gives the task to each model named, in a clone of its own. The
// project's tests run, in a checkout of their own, on the files as they began and on what each run left, and the runs
// are compared; nothing reaches the developer's files until one is kept,
// and then the other can go.
#[cfg(unix)]
#[test]
fn eval_at_a_terminal_tests_each_run_and_compares_them() {
    use serde_json::json;
    use support::{Step, chunk, done, offering, opening_as, shell};
    let sandbox = Sandbox::new();
    says_two_uncommitted(&sandbox);
    // Passes only where a run left made.txt.
    let tests =
        "[ ! -e .env ] || exit 33; [ -e made.txt ] || { echo made.txt is missing; exit 1; }";
    std::fs::create_dir_all(sandbox.work().join(".telmoni")).unwrap();
    std::fs::write(
        sandbox.work().join(".telmoni").join("settings.json"),
        json!({ "test": tests }).to_string(),
    )
    .unwrap();
    // One stand-in is the chat's agent and each run's, which is put on the
    // model named before it is given the task: only the one on small
    // makes a file.
    let models = [("small", "Small"), ("large", "Large"), ("medium", "Medium")];
    let put_on = |model: &str| {
        support::sending(&json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering(model, &models) } }))
    };
    let mut steps = vec![shell(r#"if [ "${PWD#*.runs/}" != "$PWD" ]; then"#)];
    steps.extend([shell("[ ! -e .env ] || exit 23")]);
    steps.extend(opening_as("Fake", offering("medium", &models)));
    steps.extend([
        shell("IFS= read -r line || exit 7"),
        shell(&format!(
            r#"case "$line" in *'"value":"small"'*) {}; made=yes ;; *) {}; made=no ;; esac"#,
            put_on("small"),
            put_on("large")
        )),
        shell("IFS= read -r line || exit 8"),
        shell(r#"if [ "$made" = yes ]; then printf 'made\n' >made.txt || exit 25; fi"#),
        chunk("done"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
        shell("else"),
    ]);
    steps.extend(opening_as("Fake", offering("medium", &models)));
    steps.extend([Step::UntilInputCloses, shell("fi")]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::running(
        &sandbox,
        &["eval", "make it", "--models", "small,large"],
        &path,
    );
    terminal.until("Evaluation by Fake · Small, Fake · Large".as_bytes());
    terminal.until(b"Start this evaluation?");
    // A yes typed before the question could be read is asked for again.
    let answer = |terminal: &mut OnATerminal, done: &[u8]| loop {
        terminal.keys(b"yes\r");
        if terminal.until_one_of(&[done, b"answer it again)"]) == 0 {
            break;
        }
    };
    answer(&mut terminal, b"(evaluation #1 ");
    terminal.until("Evaluation #1 · make it".as_bytes());
    terminal.until(b"before it began: tests failed (exit 1)");
    terminal.until(b"tests passed, failing before");
    terminal.until(b"tests failed (exit 1), as before");
    terminal.until(b"deletes its copy)");
    assert!(!sandbox.work().join("made.txt").exists());
    terminal.keys(b"/keep 1\r");
    terminal.until(b"? Keep this file?");
    answer(&mut terminal, b"? Discard the other run of evaluation #1");
    answer(&mut terminal, b"(run #2 discarded: its copy is deleted)");
    terminal.keys(b"/quit\r");
    let written = String::from_utf8_lossy(&terminal.ended()).into_owned();
    assert!(!written.contains("synthetic-value"), "{written}");
    let read = |file: &str| std::fs::read_to_string(sandbox.work().join(file)).ok();
    assert_eq!(read("a.txt").as_deref(), Some("two\n"));
    assert_eq!(read(".env").as_deref(), Some("KEY=synthetic-value\n"));
    let shown = sandbox.run(&["eval", "show", "1"], &[]);
    assert!(shown.status.success(), "{}", stderr(&shown));
    let shown = stdout(&shown);
    assert_eq!(read("made.txt").as_deref(), Some("made\n"));
    for part in [
        "  before it began: tests failed (exit 1) (",
        "  #1 · Fake · Small · finished\n    tests passed, failing before (",
        " · changed 1 file, +1 -0 · worked ",
        "  #2 · Fake · Large · finished\n    tests failed (exit 1), as before (",
        " · changed no file · worked ",
        "\nChoice: kept #1 (Fake · Small)\n",
    ] {
        assert!(shown.contains(part), "{part:?} in {shown}");
    }
}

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
