//! The built program, run as a person runs it, against a server played here.

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::TcpListener,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
    thread,
};

const TOKEN: &str = "tmc_private";
const NEW_TOKEN: &str = "tmc_new0123456789012345678901234567890123456789";
const LAB: &str = "01943911-1b00-7001-8000-000000000001";
const SIDE: &str = "01943911-1b00-7001-8000-000000000002";
const KEY: &str = "01943911-1b00-7001-8000-000000000003";

struct Request {
    user_agent: Option<String>,
    /// The method and path.
    line: String,
    bearer: bool,
    new_bearer: bool,
    body: String,
}

/// A status and body, or `None` for a connection dropped without an answer.
type Reply = Option<(u16, String)>;

/// A signed-in home for the program, and the server it is signed in to.
struct World {
    home: PathBuf,
    address: String,
    seen: Arc<Mutex<Vec<Request>>>,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn ok(body: &str) -> Reply {
    Some((200, body.to_owned()))
}

/// Lab, the default, and Side project.
fn workspaces() -> Reply {
    ok(&format!(
        r#"{{"workspaces":[{{"id":"{LAB}","name":"Lab","default":true}},{{"id":"{SIDE}","name":"Side project","default":false}}]}}"#
    ))
}

impl World {
    /// `answer` is given each request and how many came before it.
    fn new(answer: impl Fn(&Request, usize) -> Reply + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::clone(&seen);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut reader = BufReader::new(stream.unwrap());
                let mut head = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    head.push(line.trim_end().to_owned());
                }
                let Some(first) = head.first() else { continue };
                let header = |name: &str| {
                    head.iter().find_map(|line| {
                        let (key, value) = line.split_once(": ")?;
                        key.eq_ignore_ascii_case(name).then(|| value.to_owned())
                    })
                };
                let length = header("content-length").map_or(0, |n| n.parse().unwrap());
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let request = Request {
                    user_agent: header("user-agent"),
                    line: first.trim_end_matches(" HTTP/1.1").to_owned(),
                    bearer: header("authorization") == Some(format!("Bearer {TOKEN}")),
                    new_bearer: header("authorization") == Some(format!("Bearer {NEW_TOKEN}")),
                    body: String::from_utf8(body).unwrap(),
                };
                let mut requests = requests.lock().unwrap();
                let reply = answer(&request, requests.len());
                requests.push(request);
                drop(requests);
                if let Some((status, body)) = reply {
                    let _ = write!(
                        reader.get_mut(),
                        "HTTP/1.1 {status} Any\r\nlocation: /elsewhere\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
                        body.len()
                    );
                }
            }
        });
        let home = std::env::temp_dir().join(format!("telmoni-server-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&home).unwrap();
        std::fs::write(
            home.join("credentials.json"),
            format!(
                r#"{{"current":"{address}","servers":{{"{address}":{{"token":"{TOKEN}","workspace":null}}}}}}"#
            ),
        )
        .unwrap();
        Self {
            home,
            address,
            seen,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_telmoni"));
        command
            .args(args)
            .env_clear()
            .env("TELMONI_CONFIG_DIR", &self.home)
            .stdin(Stdio::null());
        command
    }

    /// Its stdout, after it exits with `code`; its token is never printed.
    fn run(&self, args: &[&str], code: i32) -> String {
        said(&self.command(args).output().unwrap(), code)
    }

    fn saved(&self) -> String {
        std::fs::read_to_string(self.home.join("credentials.json")).unwrap()
    }

    fn lines(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen.iter().map(|request| request.line.clone()).collect()
    }
}

fn said(output: &Output, code: i32) -> String {
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(code), "{error}");
    let stdout = String::from_utf8(output.stdout.clone()).unwrap();
    for token in [TOKEN, NEW_TOKEN] {
        assert!(!error.contains(token) && !stdout.contains(token));
    }
    if code != 0 {
        assert!(stdout.is_empty(), "{stdout}");
        assert!(!error.is_empty());
    }
    stdout
}

#[test]
fn it_prints_its_name_and_version() {
    let world = World::new(|_, _| None);
    assert_eq!(
        world.run(&["--version"], 0),
        concat!("telmoni ", env!("CARGO_PKG_VERSION"), "\n")
    );
    // What installs it goes by the same name.
    assert_eq!(env!("CARGO_PKG_NAME"), "telmoni");
}

/// Asked for nothing, it shows its help on stderr and fails: stdout is for
/// what a script asked for.
#[test]
fn with_nothing_to_do_it_shows_its_help() {
    let output = World::new(|_, _| None).command(&[]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let help = String::from_utf8(output.stderr).unwrap();
    assert!(help.contains("Usage: telmoni"), "{help}");
}

fn device(expires_in: u64) -> Reply {
    ok(&format!(
        r#"{{"device_code":"d","user_code":"BCDF-GHJK","verification_uri":"https://telmoni.example.com/device","verification_uri_complete":"","expires_in":{expires_in},"interval":1}}"#
    ))
}

#[test]
fn signing_in_waits_for_approval_and_replaces_the_old_session() {
    let world = World::new(|request, _| match request.line.as_str() {
        "POST /v1/auth/device-codes" => device(600),
        "POST /v1/auth/token" => {
            assert_eq!(request.body, r#"{"device_code":"d"}"#);
            ok(&format!(
                r#"{{"access_token":"{NEW_TOKEN}","token_type":"Bearer","expires_in":1}}"#
            ))
        }
        "DELETE /v1/auth/session" => {
            assert!(request.bearer, "the session it replaced");
            Some((204, String::new()))
        }
        _ => ok(
            r#"{"id":"01943911-1b00-7001-8000-000000000099","email":"ada@example.com","name":"Ada","display_name":null,"expires_in":1}"#,
        ),
    });
    let output = world
        .command(&["login", "--device", &world.address])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "To sign in, open https://telmoni.example.com/device and enter the code BCDF-GHJK.\n"
    );
    assert_eq!(
        said(&output, 0),
        format!("Signed in to {} as Ada (ada@example.com)\n", world.address)
    );
    assert!(world.saved().contains(NEW_TOKEN) && !world.saved().contains(TOKEN));
    let agent = format!(
        "telmoni-cli/{} ({}; {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    assert_eq!(
        world.seen.lock().unwrap()[0].user_agent.as_deref(),
        Some(agent.as_str())
    );
}

/// A login on a desktop with no program to open a page with, and the address it
/// gives in place of that.
fn login_here(world: &World) -> (std::process::Child, String) {
    let mut login = world
        .command(&["login", &world.address])
        .env("DISPLAY", ":test")
        .env("PATH", &world.home)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(login.stderr.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    let page = line
        .strip_prefix("Opening your browser to sign in. If nothing opens, go to ")
        .unwrap_or_else(|| panic!("{line}"));
    (login, page.trim_end().to_owned())
}

/// A server that starts a browser sign-in, and answers its code with `token`.
fn browser_server(token: Reply) -> World {
    World::new(move |request, _| match request.line.as_str() {
        "POST /v1/auth/browser-sign-ins" => {
            ok(r#"{"authorization_uri":"https://telmoni.example.com/device/browser?port=1"}"#)
        }
        "POST /v1/auth/token" => token.clone(),
        "DELETE /v1/auth/session" => Some((204, String::new())),
        _ => ok(
            r#"{"id":"01943911-1b00-7001-8000-000000000099","email":"ada@example.com","name":"Ada","display_name":null,"expires_in":1}"#,
        ),
    })
}

/// `GET path` on this computer's `port`, as a browser sends it.
fn browse(port: u64, path: &str) -> String {
    let mut stream =
        std::net::TcpStream::connect(("127.0.0.1", u16::try_from(port).unwrap())).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: */*\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    answer
}

/// What the program asked the server to start with: its port and `state`.
fn started(world: &World) -> (u64, String) {
    let seen = world.seen.lock().unwrap();
    let asked: serde_json::Value = serde_json::from_str(&seen[0].body).unwrap();
    assert_eq!(asked["code_challenge"].as_str().unwrap().len(), 43);
    (
        asked["port"].as_u64().unwrap(),
        asked["state"].as_str().unwrap().to_owned(),
    )
}

/// The browser's answer signs in; other requests to the port, and connections that say nothing, do not end the wait.
#[test]
fn signing_in_through_the_browser_takes_only_its_own_answer() {
    let world = browser_server(ok(&format!(
        r#"{{"access_token":"{NEW_TOKEN}","token_type":"Bearer","expires_in":1}}"#
    )));
    let (login, page) = login_here(&world);
    assert_eq!(page, "https://telmoni.example.com/device/browser?port=1");
    let (port, state) = started(&world);
    let _silent =
        std::net::TcpStream::connect(("127.0.0.1", u16::try_from(port).unwrap())).unwrap();
    for stray in ["/favicon.ico", "/callback?code=theirs&state=theirs"] {
        assert!(browse(port, stray).starts_with("HTTP/1.1 404 "), "{stray}");
    }
    let shown = browse(port, &format!("/callback?code=mine&state={state}"));
    assert!(shown.starts_with("HTTP/1.1 200 "), "{shown}");
    assert!(shown.contains("go back to your terminal"));
    let output = login.wait_with_output().unwrap();
    assert_eq!(
        said(&output, 0),
        format!("Signed in to {} as Ada (ada@example.com)\n", world.address)
    );
    assert!(world.saved().contains(NEW_TOKEN) && !world.saved().contains(TOKEN));
    let seen = world.seen.lock().unwrap();
    let sent: serde_json::Value = serde_json::from_str(&seen[1].body).unwrap();
    assert_eq!(sent["code"], "mine");
    assert_eq!(sent["code_verifier"].as_str().unwrap().len(), 43);
    assert!(
        !seen[0]
            .body
            .contains(sent["code_verifier"].as_str().unwrap())
    );
}

/// Canceled in the browser, or refused by the server, the sign-in fails and the earlier one stays.
#[test]
fn a_browser_sign_in_that_fails_keeps_the_one_before() {
    for (answer, asked, why) in [
        ("error=access_denied", 1, "the sign-in was denied"),
        ("code=stale", 2, "the server did not accept the sign-in"),
    ] {
        let world = browser_server(Some((400, r#"{"error":"invalid_grant"}"#.into())));
        let (login, _) = login_here(&world);
        let (port, state) = started(&world);
        browse(port, &format!("/callback?{answer}&state={state}"));
        let output = login.wait_with_output().unwrap();
        said(&output, 1);
        assert!(String::from_utf8_lossy(&output.stderr).contains(why));
        if asked == 2 {
            assert!(
                String::from_utf8_lossy(&output.stderr).contains("repeat the same login command")
            );
        }
        assert!(world.saved().contains(TOKEN));
        assert_eq!(world.lines().len(), asked);
    }
}

/// A failed exchange or session check must not print a diagnostic containing credentials.
#[test]
fn login_keeps_server_diagnostics_private() {
    for fail_at in ["/v1/auth/token", "/v1/auth/session"] {
        let world = World::new(move |request, _| {
            if request.line.ends_with(fail_at) {
                return Some((
                    500,
                    serde_json::json!({
                        "code": "internal",
                        "error": format!("{} {NEW_TOKEN}", request.body),
                    })
                    .to_string(),
                ));
            }
            match request.line.as_str() {
                "POST /v1/auth/browser-sign-ins" => {
                    ok(r#"{"authorization_uri":"https://telmoni.example.com/device/browser"}"#)
                }
                "POST /v1/auth/token" => ok(&format!(
                    r#"{{"access_token":"{NEW_TOKEN}","token_type":"Bearer"}}"#
                )),
                _ => None,
            }
        });
        let (login, _) = login_here(&world);
        let (port, state) = started(&world);
        browse(port, &format!("/callback?code=fixture&state={state}"));
        let output = login.wait_with_output().unwrap();
        said(&output, 1);
        let sent: serde_json::Value =
            serde_json::from_str(&world.seen.lock().unwrap()[1].body).unwrap();
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(
            !error.contains("fixture") && !error.contains(sent["code_verifier"].as_str().unwrap())
        );
        assert!(world.saved().contains(TOKEN));
    }
}

/// Only a web address is ever opened.
#[test]
fn an_address_that_is_no_web_page_is_never_opened() {
    for uri in [
        "file:///etc/passwd",
        "--help",
        "https://",
        "https:///device/browser",
        "https://localhost:99999/device/browser",
        "http://telmoni.example.com/device/browser",
        "https://a.example/ --flag",
        "calc.exe",
        "",
    ] {
        let world = World::new(move |_, _| ok(&format!(r#"{{"authorization_uri":"{uri}"}}"#)));
        let output = world
            .command(&["login", &world.address])
            .env("DISPLAY", ":test")
            .env("PATH", &world.home)
            .output()
            .unwrap();
        said(&output, 1);
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("Opening"),
            "{uri}"
        );
    }
}

/// Over SSH or without a desktop, a browser here could not come back, so a code is shown.
#[cfg(target_os = "linux")]
#[test]
fn without_a_browser_here_it_shows_a_code() {
    for environment in [
        &[][..],
        &[("DISPLAY", ":test"), ("SSH_CONNECTION", "a 1 b 2")],
        &[("DISPLAY", ":test"), ("SSH_CLIENT", "a 1 2")],
    ] {
        let world = World::new(|_, _| device(1));
        let output = world
            .command(&["login", &world.address])
            .envs(environment.iter().copied())
            .env("PATH", &world.home)
            .output()
            .unwrap();
        said(&output, 1);
        assert!(String::from_utf8_lossy(&output.stderr).contains("enter the code BCDF-GHJK."));
        assert_eq!(world.lines(), ["POST /v1/auth/device-codes"]);
    }
}

/// Scripts tell a session that is missing or over from any other failure.
#[test]
fn an_ended_or_missing_session_exits_with_4() {
    let world = World::new(|_, _| {
        Some((
            401,
            r#"{"error":"A valid access token is required.","code":"unauthenticated"}"#.into(),
        ))
    });
    world.run(&["whoami"], 4);
    world.run(&["--host", "localhost:1", "whoami"], 4);
    std::fs::remove_file(world.home.join("credentials.json")).unwrap();
    world.run(&["workspace", "list"], 4);
}

/// A failed sign-out keeps the session, so it can be tried again.
#[test]
fn signing_out_waits_for_the_server() {
    let world = World::new(|_, before| (before > 0).then(|| (204, String::new())));
    world.run(&["logout"], 1);
    assert!(world.saved().contains(TOKEN));
    assert_eq!(world.run(&["logout"], 0), "Signed out\n");
    assert!(!world.saved().contains(TOKEN));
    world.run(&["logout"], 4);
}

#[test]
fn the_session_goes_only_to_its_server() {
    let world = World::new(|_, _| Some((307, String::new())));
    world.run(&["whoami"], 1);
    assert_eq!(world.lines(), ["GET /v1/auth/session"], "not followed");
    assert!(world.seen.lock().unwrap()[0].bearer);
    world.run(&["login", "http://telmoni.example.com"], 2);
}

/// A server named wrongly is said, and nothing is sent: from the environment
/// too, and also where the command is given another server beside it.
#[test]
fn a_server_named_wrongly_is_said_before_anything_is_sent() {
    let world = World::new(|_, _| None);
    let address = world.address.as_str();
    let refused = |command: &mut Command| {
        let output = command.output().unwrap();
        said(&output, 2);
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.starts_with(
                "error: invalid value 'bad host' for '--host <HOST>': \
                 expected a server's address, such as telmoni.example.com\n"
            ),
            "{command:?}: {error}"
        );
    };
    for args in [
        &["login", "--device", address][..],
        &["login", address],
        &["logout", address],
        &["logout"],
        &["whoami"],
        &["workspace", "list"],
        &["api-key", "list"],
    ] {
        refused(world.command(&["--host", "bad host"]).args(args));
        refused(world.command(args).env("TELMONI_HOST", "bad host"));
    }
    assert_eq!(world.lines(), [""; 0]);
    assert!(world.saved().contains(TOKEN));
}

#[test]
fn a_list_that_changes_between_pages_is_read_again() {
    let world = World::new(|request, before| match (request.line.as_str(), before) {
        ("GET /v1/workspaces", 0) => ok(&format!(
            r#"{{"workspaces":[{{"id":"{KEY}","name":"Gone","default":false}}],"next":"{KEY}"}}"#
        )),
        ("GET /v1/workspaces", _) => workspaces(),
        _ => Some((
            409,
            r#"{"error":"Read it again.","code":"feed_changed"}"#.into(),
        )),
    });
    assert_eq!(
        world.run(&["workspace", "list"], 0),
        format!("* {LAB}  Lab\n  {SIDE}  Side project\n")
    );
    assert_eq!(world.lines()[1], format!("GET /v1/workspaces?after={KEY}"));
}

#[test]
fn a_workspace_whose_answer_was_lost_is_asked_for_once_more() {
    let world = World::new(|_, before| {
        (before > 0).then(|| {
            (
                200,
                format!(r#"{{"id":"{SIDE}","name":"Side project","default":false}}"#),
            )
        })
    });
    assert_eq!(
        world.run(&["workspace", "new", "Side project"], 0),
        format!("{SIDE}  Side project\n")
    );
    let seen = world.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].body, seen[1].body, "the same request ID");
    drop(seen);
    assert!(world.saved().contains(SIDE), "and it is selected");
}

/// Deleting takes the workspace's name, typed, and never the selected one.
#[test]
fn deleting_a_workspace_is_confirmed_by_its_name() {
    let world = World::new(|request, _| match request.line.as_str() {
        "GET /v1/workspaces" => workspaces(),
        _ => Some((204, String::new())),
    });
    let delete = |typed: &str| {
        let mut child = world
            .command(&["workspace", "delete", SIDE])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(typed.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    for typed in ["", "\n", "y\n", "Lab\n"] {
        said(&delete(typed), 1);
    }
    world.run(&["workspace", "delete", "Lab", "--force"], 1);
    world.run(&["workspace", "delete", "Nowhere", "--force"], 1);
    assert!(world.lines().iter().all(|line| line.starts_with("GET ")));
    assert_eq!(said(&delete("Side project\n"), 0), "Deleted Side project\n");
    assert_eq!(
        world.lines().last().unwrap(),
        &format!("DELETE /v1/workspaces/{SIDE}")
    );
}

/// A selected workspace that is gone is never swapped for another.
#[test]
fn a_lost_selection_is_said_not_replaced() {
    let world = World::new(|_, _| workspaces());
    let gone = world.saved().replace("null", &format!("\"{KEY}\""));
    std::fs::write(world.home.join("credentials.json"), gone).unwrap();
    world.run(&["workspace", "show"], 1);
    world.run(&["api-key", "create"], 1);
    assert_eq!(
        world.run(&["workspace", "select", "Lab"], 0),
        format!("{LAB}  Lab\n")
    );
    assert_eq!(
        world.run(&["workspace", "show"], 0),
        format!("{LAB}  Lab\n")
    );
}

/// Nobody has the secret of a key whose answer was lost, so it is revoked.
#[test]
fn a_key_whose_answer_was_lost_is_revoked() {
    let world = World::new(|request, _| match request.line.split(' ').next().unwrap() {
        "GET" => workspaces(),
        "POST" => None,
        _ => ok("true"),
    });
    world.run(&["api-key", "create"], 1);
    let seen = world.seen.lock().unwrap();
    let id = seen[1].body.split('"').nth(3).unwrap();
    assert_eq!(
        seen[2].line,
        format!("DELETE /v1/workspaces/{LAB}/api-keys/{id}")
    );
}

/// The server accepts an ID it never issued, so a mistyped one is said here.
#[test]
fn only_an_active_key_is_revoked() {
    let world = World::new(|request, _| match request.line.as_str() {
        "GET /v1/workspaces" => workspaces(),
        line if line.starts_with("GET ") => ok(&format!(r#"{{"items":[{{"id":"{KEY}"}}]}}"#)),
        _ => ok("true"),
    });
    world.run(&["api-key", "revoke", SIDE], 1);
    assert!(world.lines().iter().all(|line| line.starts_with("GET ")));
    assert_eq!(
        world.run(&["api-key", "revoke", KEY], 0),
        format!("Revoked {KEY}\n")
    );
}

/// Other people write workspace names: none moves the terminal's cursor.
#[test]
fn names_cannot_write_to_the_terminal() {
    let world = World::new(|_, _| {
        ok(&format!(
            r#"{{"workspaces":[{{"id":"{LAB}","name":"L\u001b[2Jab\u202e","default":true}}]}}"#
        ))
    });
    assert_eq!(
        world.run(&["workspace", "show"], 0),
        format!("{LAB}  L[2Jab\n")
    );
}

/// Names that are shown alike are one name to whoever types it: nothing is
/// chosen for them, and the ID tells the two apart.
#[test]
fn names_shown_alike_need_the_id() {
    let world = World::new(|_, _| {
        ok(&format!(
            r#"{{"workspaces":[{{"id":"{LAB}","name":"Lab","default":true}},{{"id":"{SIDE}","name":"Lab\u200b","default":false}}]}}"#
        ))
    });
    let before = world.saved();
    for typed in [
        &["workspace", "select", "Lab"][..],
        &["workspace", "delete", "Lab", "--force"],
        // Pasted from where the other's name was copied whole.
        &["workspace", "select", "Lab\u{200b}"],
    ] {
        let output = world.command(typed).output().unwrap();
        said(&output, 1);
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains("2 workspaces are called Lab: use the ID"),
            "{error}"
        );
    }
    assert_eq!(world.lines(), ["GET /v1/workspaces"; 3]);
    assert_eq!(world.saved(), before, "none was selected");
    assert_eq!(
        world.run(&["workspace", "list"], 0),
        format!("* {LAB}  Lab\n  {SIDE}  Lab\n")
    );
    assert_eq!(
        world.run(&["workspace", "select", SIDE], 0),
        format!("{SIDE}  Lab\n")
    );
}

/// An ID pasted with a character that the list leaves out of a name is still
/// an ID: it is no name, and finds only the workspace that has it.
#[test]
fn an_id_pasted_with_what_the_list_leaves_out_is_still_an_id() {
    let world = World::new(|_, _| {
        ok(&format!(
            r#"{{"workspaces":[{{"id":"{SIDE}","name":"{KEY}","default":false}}]}}"#
        ))
    });
    let before = world.saved();
    let pasted = [
        format!("{KEY}\r"),
        format!("{KEY}\u{200b}"),
        format!("\u{feff}{KEY}"),
    ];
    for id in &pasted {
        for typed in [
            &["workspace", "select", id.as_str()][..],
            &["workspace", "delete", id.as_str(), "--force"],
        ] {
            let output = world.command(typed).output().unwrap();
            said(&output, 1);
            let error = String::from_utf8(output.stderr).unwrap();
            let none = format!("you have no workspace with ID {KEY}");
            assert!(error.contains(&none), "{error}");
        }
    }
    assert_eq!(world.lines(), ["GET /v1/workspaces"; 6]);
    assert_eq!(world.saved(), before, "none was selected");
    assert_eq!(
        world.run(&["workspace", "select", &format!("{SIDE}\r")], 0),
        format!("{SIDE}  {KEY}\n")
    );
}

/// The name typed to confirm a deletion is read as it is shown: pasted from
/// where it was copied whole, with what the list leaves out, it is the same
/// name. What shows nothing confirms nothing, also where the name is that.
#[test]
fn a_deletion_is_confirmed_by_the_name_as_it_is_shown() {
    let world = World::new(|request, _| match request.line.as_str() {
        "GET /v1/workspaces" => ok(&format!(
            r#"{{"workspaces":[{{"id":"{LAB}","name":"Lab","default":true}},{{"id":"{SIDE}","name":"Side\u200b","default":false}},{{"id":"{KEY}","name":"\u200b","default":false}}]}}"#
        )),
        _ => Some((204, String::new())),
    });
    let delete_one = |id: &str, typed: &str| {
        let mut child = world
            .command(&["workspace", "delete", id])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(typed.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let delete = |typed: &str| delete_one(SIDE, typed);
    for typed in ["\u{200b}\n", "Sid\u{200b}\n", "Lab\n"] {
        said(&delete(typed), 1);
    }
    // Its name shows nothing: neither that name pasted whole confirms, nor
    // anything else that shows nothing.
    for typed in ["\u{200b}\n", "\u{feff}\n", " \n", "\n"] {
        said(&delete_one(KEY, typed), 1);
    }
    assert!(world.lines().iter().all(|line| line.starts_with("GET ")));
    for typed in ["Side\u{200b}\n", "Side\n"] {
        assert_eq!(said(&delete(typed), 0), "Deleted Side\n", "{typed:?}");
        assert_eq!(
            world.lines().last().unwrap(),
            &format!("DELETE /v1/workspaces/{SIDE}")
        );
    }
}

#[test]
fn an_unknown_id_never_matches_a_name_even_with_force() {
    let world = World::new(|_, _| {
        ok(&format!(
            r#"{{"workspaces":[{{"id":"{SIDE}","name":"{KEY}","default":false}}]}}"#
        ))
    });
    world.run(&["workspace", "select", KEY], 1);
    world.run(&["workspace", "delete", KEY, "--force"], 1);
    assert_eq!(world.lines(), ["GET /v1/workspaces"; 2]);
    assert_eq!(
        world.run(&["workspace", "select", SIDE], 0),
        format!("{SIDE}  {KEY}\n")
    );
}

#[test]
fn an_empty_display_name_cannot_confirm_deletion_on_eof() {
    let world = World::new(|_, _| {
        ok(&format!(
            r#"{{"workspaces":[{{"id":"{SIDE}","name":"\u202e","default":false}}]}}"#
        ))
    });
    world.run(&["workspace", "delete", SIDE], 1);
    assert_eq!(world.lines(), ["GET /v1/workspaces"]);
}

#[test]
fn rejoining_between_pages_restarts_the_list() {
    let world = World::new(|_, before| match before {
        0 => ok(&format!(
            r#"{{"workspaces":[{{"id":"{SIDE}","name":"Old","default":false}}],"next":"{KEY}"}}"#
        )),
        1 => workspaces(),
        2 => ok(&format!(
            r#"{{"workspaces":[{{"id":"{LAB}","name":"Lab","default":true}}],"next":"{KEY}"}}"#
        )),
        _ => ok(&format!(
            r#"{{"workspaces":[{{"id":"{SIDE}","name":"New","default":false}}]}}"#
        )),
    });
    assert_eq!(
        world.run(&["workspace", "list"], 0),
        format!("* {LAB}  Lab\n  {SIDE}  New\n")
    );
    assert_eq!(
        world.lines(),
        [
            "GET /v1/workspaces",
            &format!("GET /v1/workspaces?after={KEY}"),
            "GET /v1/workspaces",
            &format!("GET /v1/workspaces?after={KEY}"),
        ]
    );
}

#[test]
fn repeated_workspaces_and_cursors_stop_before_any_output() {
    for repeated_cursor in [true, false] {
        let world = World::new(move |_, before| {
            if before >= 6 {
                return workspaces();
            }
            let next = if before % 2 == 0 || repeated_cursor {
                KEY
            } else {
                SIDE
            };
            ok(&format!(
                r#"{{"workspaces":[{{"id":"{LAB}","name":"Lab","default":true}}],"next":"{next}"}}"#
            ))
        });
        world.run(&["workspace", "list"], 1);
        assert_eq!(world.lines().len(), if repeated_cursor { 2 } else { 6 });
    }
}

#[test]
fn key_pages_advance_in_id_order_or_fail_together() {
    for repeat in [false, true] {
        let world = World::new(move |_, before| match before {
            0 => workspaces(),
            1 => ok(&format!(
                r#"{{"items":[{{"id":"{SIDE}"}}],"next":"{SIDE}"}}"#
            )),
            2 if repeat => ok(&format!(
                r#"{{"items":[{{"id":"{SIDE}"}}],"next":"{SIDE}"}}"#
            )),
            _ => ok(&format!(r#"{{"items":[{{"id":"{KEY}"}}]}}"#)),
        });
        let output = world.run(&["api-key", "list"], i32::from(repeat));
        if !repeat {
            assert_eq!(output, format!("{SIDE}\n{KEY}\n"));
        }
        assert_eq!(world.lines().len(), 3);
        assert_eq!(
            world.lines()[2],
            format!("GET /v1/workspaces/{LAB}/api-keys?after={SIDE}")
        );
    }
}

#[test]
fn deletion_waits_for_confirmation_from_the_server() {
    let world = World::new(|request, _| match request.line.as_str() {
        "GET /v1/workspaces" => workspaces(),
        line if line.starts_with("GET ") => ok(&format!(r#"{{"items":[{{"id":"{KEY}"}}]}}"#)),
        line if line.ends_with(KEY) => ok("false"),
        _ => ok("<html>Sign in</html>"),
    });
    world.run(&["workspace", "delete", SIDE, "--force"], 1);
    world.run(&["api-key", "revoke", KEY], 1);
    world.run(&["logout"], 1);
    assert!(world.saved().contains(TOKEN));
}

fn issue(request: &Request, id: Option<&str>, secret: &str) -> Reply {
    let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
    let requested = body["id"].as_str().unwrap();
    ok(&serde_json::json!({"id": id.unwrap_or(requested), "secret": secret}).to_string())
}

#[test]
fn a_closed_pipe_revokes_the_key_instead_of_losing_it() {
    let world = World::new(|request, _| match request.line.as_str() {
        "GET /v1/workspaces" => workspaces(),
        line if line.starts_with("POST ") => {
            issue(request, None, &format!("tmp_{}", "a".repeat(43)))
        }
        _ => ok("true"),
    });
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = world
        .command(&["api-key", "create"])
        .stdout(writer)
        .output()
        .unwrap();
    said(&output, 1);
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(err.contains("could not write the key"), "{err}");
    assert!(!err.contains("tmp_") && !err.contains("Issued key"));
    let seen = world.seen.lock().unwrap();
    let body: serde_json::Value = serde_json::from_str(&seen[1].body).unwrap();
    let id = body["id"].as_str().unwrap();
    assert_eq!(
        seen[2].line,
        format!("DELETE /v1/workspaces/{LAB}/api-keys/{id}")
    );
}

#[test]
fn invalid_issuance_never_prints_a_secret_and_cleans_up_the_requested_id() {
    for wrong_id in [true, false] {
        let world = World::new(move |request, _| match request.line.as_str() {
            "GET /v1/workspaces" => workspaces(),
            line if line.starts_with("POST ") && wrong_id => {
                issue(request, Some(KEY), &format!("tmp_{}", "b".repeat(43)))
            }
            line if line.starts_with("POST ") => issue(request, None, "tmp_incomplete"),
            _ => ok("<html>Sign in</html>"),
        });
        let output = world.command(&["api-key", "create"]).output().unwrap();
        said(&output, 1);
        let seen = world.seen.lock().unwrap();
        let body: serde_json::Value = serde_json::from_str(&seen[1].body).unwrap();
        let id = body["id"].as_str().unwrap();
        assert_eq!(
            seen[2].line,
            format!("DELETE /v1/workspaces/{LAB}/api-keys/{id}")
        );
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(err.contains(id) && !err.contains("tmp_"));
    }
}

#[test]
fn a_refused_issue_never_revokes_an_existing_key() {
    let world = World::new(|_, before| match before {
        0 => workspaces(),
        _ => Some((
            409,
            r#"{"code":"conflict","error":"Already issued."}"#.into(),
        )),
    });
    world.run(&["api-key", "create"], 1);
    assert_eq!(
        world.lines(),
        [
            "GET /v1/workspaces",
            &format!("POST /v1/workspaces/{LAB}/api-keys")
        ]
    );
}

#[test]
fn a_failed_selection_reports_the_workspace_that_was_already_created() {
    let world = World::new(|_, _| {
        ok(&format!(
            r#"{{"id":"{SIDE}","name":"Side project","default":false}}"#
        ))
    });
    std::fs::create_dir(world.home.join("credentials.lock")).unwrap();
    let output = world
        .command(&["workspace", "new", "Side project"])
        .output()
        .unwrap();
    said(&output, 1);
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(
        err.contains("created workspace") && err.contains(SIDE),
        "{err}"
    );
    assert_eq!(world.lines(), ["POST /v1/workspaces"]);
}

#[test]
fn a_received_poll_error_is_not_reported_as_expiry() {
    let world = World::new(|_, before| match before {
        0 => device(4),
        _ => Some((
            500,
            r#"{"code":"internal","error":"internal failure"}"#.into(),
        )),
    });
    let output = world
        .command(&["login", "--device", &world.address])
        .output()
        .unwrap();
    said(&output, 1);
    assert!(String::from_utf8_lossy(&output.stderr).contains("answered 500"));
    assert_eq!(
        world.lines(),
        ["POST /v1/auth/device-codes", "POST /v1/auth/token"]
    );
    assert!(world.saved().contains(TOKEN));
}

#[test]
fn a_lost_poll_slows_the_next_attempt() {
    let world = World::new(|_, before| match before {
        0 => device(3),
        _ => None,
    });
    world.run(&["login", "--device", &world.address], 1);
    assert_eq!(
        world.lines(),
        ["POST /v1/auth/device-codes", "POST /v1/auth/token"]
    );
}

#[test]
fn the_last_wait_never_polls_past_expiry() {
    let world = World::new(|_, before| match before {
        0 => device(1),
        _ => Some((400, r#"{"error":"expired_token"}"#.into())),
    });
    world.run(&["login", "--device", &world.address], 1);
    assert_eq!(world.lines(), ["POST /v1/auth/device-codes"]);
}

#[test]
fn an_invalid_grant_ends_polling_without_claiming_the_code_expired() {
    let world = World::new(|_, before| match before {
        0 => device(10),
        _ => Some((400, r#"{"error":"invalid_grant"}"#.into())),
    });
    let output = world
        .command(&["login", "--device", &world.address])
        .output()
        .unwrap();
    said(&output, 1);
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid or already used"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("repeat the same login command"));
    assert_eq!(world.lines().len(), 2);
}

#[test]
fn a_failed_session_check_leaves_the_previous_sign_in_in_place() {
    let world = World::new(|request, _| match request.line.as_str() {
        "POST /v1/auth/device-codes" => device(10),
        "POST /v1/auth/token" => ok(&format!(
            r#"{{"access_token":"{NEW_TOKEN}","token_type":"Bearer","expires_in":90}}"#
        )),
        "GET /v1/auth/session" => ok("{}"),
        _ => Some((204, String::new())),
    });
    let saved = world.saved();
    world.run(&["login", "--device", &world.address], 1);
    assert_eq!(world.saved(), saved);
    assert_eq!(
        world.lines(),
        [
            "POST /v1/auth/device-codes",
            "POST /v1/auth/token",
            "GET /v1/auth/session",
            "DELETE /v1/auth/session"
        ]
    );
    let seen = world.seen.lock().unwrap();
    assert!(
        seen[2].new_bearer && seen[3].new_bearer,
        "only the new session is checked and ended"
    );
}

#[test]
fn a_workspace_page_needs_results_to_continue() {
    let world = World::new(|_, before| match before {
        0 => ok(&format!(r#"{{"workspaces":[],"next":"{KEY}"}}"#)),
        _ => workspaces(),
    });
    world.run(&["workspace", "list"], 1);
    assert_eq!(world.lines(), ["GET /v1/workspaces"]);
}

#[test]
fn a_workspace_key_cannot_replace_a_device_session() {
    let secret = format!("tmp_{}", "a".repeat(43));
    let response =
        serde_json::json!({"access_token": secret, "token_type": "Bearer", "expires_in": 90});
    let world = World::new(move |_, before| match before {
        0 => device(10),
        _ => ok(&response.to_string()),
    });
    let saved = world.saved();
    let output = world
        .command(&["login", "--device", &world.address])
        .output()
        .unwrap();
    said(&output, 1);
    assert!(!String::from_utf8_lossy(&output.stderr).contains(&secret));
    assert_eq!(world.saved(), saved);
    assert_eq!(
        world.lines(),
        ["POST /v1/auth/device-codes", "POST /v1/auth/token"]
    );
}

#[test]
fn only_stdout_receives_the_one_time_secret() {
    let secret = format!("tmp_{}", "a".repeat(43));
    let reply = secret.clone();
    let world = World::new(move |request, _| match request.line.as_str() {
        "GET /v1/workspaces" => workspaces(),
        _ => issue(request, None, &reply),
    });
    let output = world.command(&["api-key", "create"]).output().unwrap();
    assert_eq!(said(&output, 0), format!("{secret}\n"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(&secret));
    assert!(!world.saved().contains(&secret));
    assert_eq!(
        world.lines(),
        [
            "GET /v1/workspaces",
            &format!("POST /v1/workspaces/{LAB}/api-keys")
        ]
    );
}

/// Serves `world` over TLS as `localhost`, by a certificate from a private
/// authority of its own: the port, and the authority as PEM.
#[cfg(target_os = "linux")]
fn over_tls(world: &World) -> (u16, String) {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
    use rustls::{ServerConfig, ServerConnection, StreamOwned, pki_types::PrivatePkcs8KeyDer};

    let mut authority = CertificateParams::default();
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let authority_key = KeyPair::generate().unwrap();
    let trusted = authority.self_signed(&authority_key).unwrap().pem();
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new(["localhost".to_owned()])
        .unwrap()
        .signed_by(&key, &Issuer::new(authority, authority_key))
        .unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
    let config = Arc::new(config);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let upstream = world.address.strip_prefix("http://").unwrap().to_owned();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let connection = ServerConnection::new(Arc::clone(&config)).unwrap();
            let mut client = BufReader::new(StreamOwned::new(connection, stream.unwrap()));
            let mut head = String::new();
            // A client that refuses the certificate sends no request.
            while !head.ends_with("\r\n\r\n") {
                if client.read_line(&mut head).unwrap_or(0) == 0 {
                    break;
                }
            }
            if !head.ends_with("\r\n\r\n") {
                continue;
            }
            let mut server = std::net::TcpStream::connect(&upstream).unwrap();
            server.write_all(head.as_bytes()).unwrap();
            let mut reply = Vec::new();
            server.read_to_end(&mut reply).unwrap();
            let client = client.get_mut();
            client.write_all(&reply).unwrap();
            client.conn.send_close_notify();
            client.flush().unwrap();
        }
    });
    (port, trusted)
}

/// Over HTTPS the session goes only to a server that proves its name by an
/// authority this computer trusts, a private one included.
#[cfg(target_os = "linux")]
#[test]
fn https_trusts_an_installed_authority_and_no_other() {
    let world = World::new(|_, _| {
        ok(
            r#"{"id":"01943911-1b00-7001-8000-000000000099","email":"ada@example.com","name":"Ada","display_name":null,"expires_in":1}"#,
        )
    });
    let (port, trusted) = over_tls(&world);
    let (_, stranger) = over_tls(&world);
    let whoami = |host: &str, authority: &str| {
        let server = format!("https://{host}:{port}");
        std::fs::write(
            world.home.join("credentials.json"),
            world.saved().replace(&world.address, &server),
        )
        .unwrap();
        let file = world.home.join("authority.pem");
        std::fs::write(&file, authority).unwrap();
        let output = world
            .command(&["--host", &server, "whoami"])
            .env("SSL_CERT_FILE", file)
            .output()
            .unwrap();
        // Back to the address the next call replaces.
        let saved = world.saved().replace(&server, &world.address);
        std::fs::write(world.home.join("credentials.json"), saved).unwrap();
        output
    };
    for (host, authority) in [("localhost", &stranger), ("127.0.0.1", &trusted)] {
        let refused = whoami(host, authority);
        said(&refused, 1);
        let error = String::from_utf8_lossy(&refused.stderr);
        assert!(error.contains("certificate"), "{error}");
    }
    assert!(world.lines().is_empty(), "nothing was sent");
    assert_eq!(
        said(&whoami("localhost", &trusted), 0),
        format!("Signed in as Ada (ada@example.com)\nServer: https://localhost:{port}\n")
    );
    assert!(world.seen.lock().unwrap()[0].bearer);
}
