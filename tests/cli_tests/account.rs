//! Signing in and out, the saved session, configuration, and what reaches the output.

use super::*;

const ACME: &str = "0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f04";

const LAB: &str = "0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f05";

/// The transport's refusal of plain HTTP to another host, before any socket.
const CLEARTEXT_REFUSED: &str = "refusing to send credentials over unencrypted HTTP";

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

    // URL cleanup can erase a credential before the original spelling reaches the screen.
    let marker = "tmc_synthetic_marker";
    let unsafe_url = format!("https://config.example/{marker}/../");
    let out = sandbox.run(&["config", "set", "endpoint", &unsafe_url], &[]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).is_empty() && !stderr(&out).contains(marker));
    assert!(!std::fs::read_to_string(&path).unwrap().contains(marker));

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

#[test]
fn verbose_answers_log_status_without_response_headers() {
    let sandbox = Sandbox::new();
    let (endpoint, served) = platform(vec![(200, r#"{"workspaces":[]}"#)]);
    plant_session(&sandbox.telmoni_dir(), &endpoint, "tmc_secret_token");
    let out = sandbox.run(&["-v", "workspaces"], &[]);
    let log = stderr(&out);
    assert!(out.status.success(), "{log}");
    assert!(log.contains("answer") && log.contains("200"), "{log}");
    assert!(!log.contains("content_type") && !log.contains("application/json"));
    assert!(!log.contains("tmc_secret_token"));
    assert_eq!(served.join().unwrap().len(), 1);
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
