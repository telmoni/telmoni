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
