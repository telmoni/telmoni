//! Unit tests of the transport seam, the credentials store, the error
//! parser, signing in and the `/cli/v1` calls.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use telmoni::auth::storage::{CredentialsStore, NotSignedIn, SavedSession};
use telmoni::transport::{LaneAnswer, LaneRequest, Transport, build_user_agent, parse_lane_error};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

/// A store of the test's own, in a folder of its own.
fn temp_store() -> CredentialsStore {
    CredentialsStore::new(temp_folder().join("credentials.json"))
}

#[derive(Default, Clone)]
struct MockTransport {
    answers: Arc<Mutex<VecDeque<anyhow::Result<LaneAnswer>>>>,
    pub requests: Arc<Mutex<Vec<LaneRequest>>>,
}

impl MockTransport {
    fn new() -> Self {
        Self::default()
    }

    fn push_answer(&self, status: u16, body: impl Into<String>) {
        if let Ok(mut answers) = self.answers.lock() {
            answers.push_back(Ok(LaneAnswer {
                status,
                content_type: Some("application/json".to_string()),
                body: body.into(),
            }));
        }
    }

    fn push_error(&self, err: anyhow::Error) {
        if let Ok(mut answers) = self.answers.lock() {
            answers.push_back(Err(err));
        }
    }
}

/// ⚠ An answer left over means the code sent fewer requests than the test
/// scripted. Only the last handle checks, and not over a failure already there.
impl Drop for MockTransport {
    fn drop(&mut self) {
        if Arc::strong_count(&self.answers) == 1
            && !std::thread::panicking()
            && let Ok(answers) = self.answers.lock()
        {
            assert_eq!(answers.len(), 0, "scripted answers were never asked for");
        }
    }
}

/// More requests than any test makes: a loop that never ends fails here,
/// rather than growing the recorded list without bound.
const MOST_REQUESTS: usize = 200;

impl Transport for MockTransport {
    async fn send(&self, req: LaneRequest) -> anyhow::Result<LaneAnswer> {
        if let Ok(mut requests) = self.requests.lock() {
            if requests.len() >= MOST_REQUESTS {
                panic!("more than {MOST_REQUESTS} requests: a loop that never ends");
            }
            requests.push(req);
        }
        let next = self
            .answers
            .lock()
            .map_err(|e| anyhow::anyhow!("mutex poisoned: {e}"))?
            .pop_front();
        match next {
            Some(res) => res,
            None => anyhow::bail!("unexpected request to MockTransport"),
        }
    }
}

// An endpoint with a user or password in it is refused from every source, and
// never quoted: reqwest would send them as a second Authorization header,
// which the platform refuses beside the session.
#[test]
fn test_an_endpoint_with_credentials_is_refused() {
    use telmoni::config::{Config, ConfigKey, resolve_endpoint, set_config_value};

    for url in [
        "https://user:hunter2@telmoni.example.com",
        "HTTPS://user:hunter2@telmoni.example.com",
        "user:hunter2@telmoni.example.com",
        "https://user@telmoni.example.com",
        "http://:hunter2@localhost:3000",
    ] {
        let configured = Config {
            endpoint: Some(url.to_owned()),
            ..Config::default()
        };
        for (err, source) in [
            (
                resolve_endpoint(Some(url), None, &Config::default()),
                "--endpoint",
            ),
            (
                resolve_endpoint(None, Some(url), &Config::default()),
                "TELMONI_ENDPOINT",
            ),
            (
                resolve_endpoint(None, None, &configured),
                "configuration file",
            ),
        ] {
            let err = err.unwrap_err().to_string();
            assert!(err.contains(source), "{url}: {err}");
            assert!(err.contains("user or password"), "{url}: {err}");
            assert!(!err.contains("hunter2"), "{url}: {err}");
        }
    }
    assert_eq!(
        resolve_endpoint(
            Some("https://telmoni.example.com"),
            None,
            &Config::default()
        )
        .unwrap(),
        "https://telmoni.example.com"
    );

    let path = temp_folder().join("config.json");
    let err = set_config_value(
        &path,
        ConfigKey::Endpoint,
        "https://user:hunter2@telmoni.example.com",
    )
    .unwrap_err()
    .to_string();
    assert!(!err.contains("hunter2"), "{err}");
    assert!(!path.exists());

    // One that does not parse is refused by its source too, still unquoted.
    let broken = "https://ada:hunter2@telmoni.example.com:443x";
    let err = resolve_endpoint(Some(broken), None, &Config::default())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("--endpoint") && err.contains("not a URL"),
        "{err}"
    );
    assert!(!err.contains("hunter2"), "{err}");
    let err = set_config_value(&path, ConfigKey::Endpoint, broken)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("not a URL") && !err.contains("hunter2"),
        "{err}"
    );
    assert!(!path.exists());
}

// A lane path extends the intended host and base path, or the base is refused unquoted.
#[test]
fn an_endpoint_is_an_http_base_url() {
    use telmoni::config::{Config, ConfigKey, resolve_endpoint, set_config_value};

    let config = Config::default();
    for (value, expected) in [
        (
            "HtTpS://deploy.example/base/",
            "https://deploy.example/base",
        ),
        ("localhost:443/base", "http://localhost:443/base"),
        ("deploy.example:80/base", "https://deploy.example:80/base"),
        ("app.localhost/base/", "https://app.localhost/base"),
    ] {
        assert_eq!(
            resolve_endpoint(Some(value), None, &config).unwrap(),
            expected
        );
    }
    let path = temp_folder().join("config.json");
    for value in [
        "https:",
        "https://",
        "https:///private-marker",
        "//private-marker.example",
        "/private-marker.example",
        "ftp://private-marker.example",
        "https://deploy.example/base?private-marker",
        "deploy.example#private-marker",
    ] {
        let resolved = resolve_endpoint(Some(value), Some("fallback.example"), &config);
        let err = resolved.unwrap_err().to_string();
        assert!(
            err.contains("--endpoint") && !err.contains("private-marker"),
            "{err}"
        );
        let err = set_config_value(&path, ConfigKey::Endpoint, value)
            .unwrap_err()
            .to_string();
        assert!(!err.contains("private-marker"), "{err}");
        assert!(!path.exists());
    }
}

// The User-Agent string's shape
#[test]
fn test_user_agent_shape() {
    let ua = build_user_agent();
    assert!(
        ua.starts_with("telmoni-cli/"),
        "User-Agent should start with telmoni-cli/: {ua}"
    );
    assert!(
        ua.contains(&format!("telmoni-cli/{}", env!("CARGO_PKG_VERSION"))),
        "User-Agent should contain pkg version: {ua}"
    );
    assert!(
        ua.contains(std::env::consts::OS),
        "User-Agent should contain OS: {ua}"
    );
    assert!(
        ua.contains(std::env::consts::ARCH),
        "User-Agent should contain ARCH: {ua}"
    );
}

// A saved session round-trips; a corrupt file, or one without its token, reads as not signed in
#[test]
fn test_credentials_round_trip() {
    let store = temp_store();

    // Not signed in initially
    assert!(store.load().is_none());

    let saved = SavedSession {
        endpoint: "https://custom.telmoni.example.com".to_string(),
        token: "tmc_secret_token".to_string(),
        updated_at: 1790000050,
    };

    store.save(&saved).unwrap();
    let loaded = store.load().expect("should load the saved session");
    assert_eq!(loaded, saved);

    // Unparsable file reads as not signed in
    std::fs::write(&store.path, "corrupted { invalid json").unwrap();
    assert!(store.load().is_none());

    // And a file without its token
    std::fs::write(
        &store.path,
        r#"{"endpoint":"https://telmoni.example.com","updated_at":100}"#,
    )
    .unwrap();
    assert!(store.load().is_none());

    // An invalid saved base cannot direct authenticated calls or disclose its query.
    for endpoint in ["https://custom.example/?private=query", "custom.example"] {
        let invalid = SavedSession {
            endpoint: endpoint.to_owned(),
            ..saved.clone()
        };
        store.save(&invalid).unwrap();
        assert!(store.load().is_none());
    }

    // Clear deletes the file
    store.save(&saved).unwrap();
    assert!(store.path.exists());
    store.clear().unwrap();
    assert!(!store.path.exists());

    // Clear says so when the file cannot be deleted: a directory in its place
    std::fs::create_dir(&store.path).unwrap();
    assert!(store.clear().is_err());
    std::fs::remove_dir(&store.path).unwrap();
}

// The LaneError parser reads { "error": … }, a problem with or without detail, text and no body
#[test]
fn test_lane_error_parser() {
    // { "error": ... }
    let answer1 = LaneAnswer {
        status: 503,
        content_type: Some("application/json".to_string()),
        body: r#"{"error":"upstream unavailable"}"#.to_string(),
    };
    let err1 = parse_lane_error(&answer1);
    assert_eq!(err1.status, 503);
    assert_eq!(err1.message, "upstream unavailable");

    // Problem with detail
    let answer2 = LaneAnswer {
        status: 429,
        content_type: Some("application/problem+json".to_string()),
        body: r#"{"type":"about:blank","title":"Too Many Requests","status":429,"detail":"retry after 45s"}"#.to_string(),
    };
    let err2 = parse_lane_error(&answer2);
    assert_eq!(err2.status, 429);
    assert_eq!(err2.message, "Too Many Requests: retry after 45s");

    // Problem without detail
    let answer3 = LaneAnswer {
        status: 403,
        content_type: Some("application/problem+json".to_string()),
        body: r#"{"type":"about:blank","title":"Forbidden","status":403}"#.to_string(),
    };
    let err3 = parse_lane_error(&answer3);
    assert_eq!(err3.status, 403);
    assert_eq!(err3.message, "Forbidden");

    // Plain-text body
    let answer4 = LaneAnswer {
        status: 502,
        content_type: Some("text/plain".to_string()),
        body: "bad gateway from proxy".to_string(),
    };
    let err4 = parse_lane_error(&answer4);
    assert_eq!(err4.status, 502);
    assert_eq!(err4.message, "request failed (502) bad gateway from proxy");

    // No body at all
    let answer5 = LaneAnswer {
        status: 504,
        content_type: None,
        body: String::new(),
    };
    assert_eq!(parse_lane_error(&answer5).message, "request failed (504)");
}

// Endpoint: flag, TELMONI_ENDPOINT, then file, or an error; blanks skipped, trailing slash dropped
#[test]
fn test_endpoint_precedence() {
    use telmoni::config::{Config, resolve_endpoint};

    let config = Config {
        endpoint: Some("https://from-config.example/".to_string()),
        ..Config::default()
    };
    assert_eq!(
        resolve_endpoint(
            Some("https://flag.example/"),
            Some("https://env.example"),
            &config
        )
        .unwrap(),
        "https://flag.example"
    );
    assert_eq!(
        resolve_endpoint(Some("  "), Some("https://env.example"), &config).unwrap(),
        "https://env.example"
    );
    assert_eq!(
        resolve_endpoint(None, None, &config).unwrap(),
        "https://from-config.example"
    );
    assert_eq!(
        resolve_endpoint(None, Some(""), &Config::default()).unwrap(),
        telmoni::config::DEFAULT_ENDPOINT
    );
    assert_eq!(
        resolve_endpoint(Some("api.example.com/"), None, &Config::default()).unwrap(),
        "https://api.example.com"
    );
    assert_eq!(
        resolve_endpoint(Some("localhost:3000/"), None, &Config::default()).unwrap(),
        "http://localhost:3000"
    );
    assert_eq!(
        resolve_endpoint(Some("127.0.0.1:8080"), None, &Config::default()).unwrap(),
        "http://127.0.0.1:8080"
    );
    assert_eq!(
        resolve_endpoint(Some("[::1]:3000"), None, &Config::default()).unwrap(),
        "http://[::1]:3000"
    );
    // A bare host gets plain HTTP only when it is this machine, not when its
    // name merely starts like one that is.
    assert_eq!(
        resolve_endpoint(Some("localhost.example.com"), None, &Config::default()).unwrap(),
        "https://localhost.example.com"
    );
    assert_eq!(
        resolve_endpoint(Some("127.0.0.1.example.com"), None, &Config::default()).unwrap(),
        "https://127.0.0.1.example.com"
    );
    assert_eq!(
        resolve_endpoint(Some(" / "), Some("https://env.example"), &Config::default()).unwrap(),
        "https://env.example"
    );
}

// status with nothing saved is NotSignedIn, which main exits 4 on, and sends nothing
#[tokio::test]
async fn test_status_signed_out() {
    use telmoni::commands::status;
    use telmoni::config::Config;

    let store = temp_store();
    let transport = MockTransport::new();

    let err = status::execute(
        status::StatusArgs { json: true },
        &transport,
        &store,
        &Config::default(),
        None,
    )
    .await
    .unwrap_err();

    assert!(err.is::<NotSignedIn>(), "{err}");
    assert!(transport.requests.lock().unwrap().is_empty());
}

// The credentials file: 0600 in a 0700 folder, an older 0644 one made 0600, and no temporary left
#[cfg(unix)]
#[test]
fn test_credentials_file_is_private() {
    use std::os::unix::fs::PermissionsExt;

    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("telmoni-perm-{}-{}", std::process::id(), n));
    let _ = std::fs::remove_dir_all(&dir);
    let store = CredentialsStore::new(dir.join("telmoni").join("credentials.json"));
    let creds = SavedSession::new(
        "https://telmoni.example.com".to_string(),
        "tmc_token".to_string(),
    );
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;

    store.save(&creds).unwrap();
    assert_eq!(mode(&store.path), 0o600);
    assert_eq!(mode(store.path.parent().unwrap()), 0o700);

    std::fs::set_permissions(&store.path, std::fs::Permissions::from_mode(0o644)).unwrap();
    store.save(&creds).unwrap();
    assert_eq!(
        mode(&store.path),
        0o600,
        "an older, looser file is replaced"
    );
    assert_eq!(store.load(), Some(creds));

    assert_eq!(mode(&store.path.with_added_extension("lock")), 0o600);
    let mut leftovers: Vec<_> = std::fs::read_dir(store.path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    leftovers.sort();
    assert_eq!(
        leftovers,
        ["credentials.json", "credentials.json.lock"].map(std::ffi::OsString::from)
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

// A request is refused by where it goes, not by what it carries: one with no
// bearer stops before any socket too.
#[tokio::test]
async fn test_reqwest_transport_refuses_cleartext_http() {
    use telmoni::transport::{LaneRequest, ReqwestTransport, Transport};

    let transport = ReqwestTransport::new().unwrap();
    for bearer in [Some("tmc_secret_token".to_string()), None] {
        let req = LaneRequest {
            method: reqwest::Method::GET,
            url: "http://remote-insecure.example.com/cli/v1/me".to_string(),
            bearer,
            body: None,
        };
        let err = transport.send(req).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("refusing to send credentials over unencrypted HTTP"),
            "expected cleartext refusal, got: {err}"
        );
    }
}

/// The real transport hands on a 401 whose body the connection cut short.
#[tokio::test]
async fn test_reqwest_transport_keeps_a_refusal_cut_short() {
    use std::time::Duration;
    use telmoni::transport::{LaneRequest, ReqwestTransport, Transport};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    for (status, kept) in [
        ("401 Unauthorized", true),
        ("503 Service Unavailable", false),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/cli/v1/me", listener.local_addr().unwrap());
        let serve = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            let response = format!("HTTP/1.1 {status}\r\nContent-Length: 64\r\n\r\ncut");
            stream.write_all(response.as_bytes()).await.unwrap();
        };
        let transport = ReqwestTransport::new().unwrap();
        let send = transport.send(LaneRequest {
            method: reqwest::Method::GET,
            url,
            bearer: Some("tmc_test".to_string()),
            body: None,
        });
        tokio::pin!(send);
        let answer = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::select! {
                () = serve => send.await,
                _ = &mut send => panic!("request finished before the fixture sent {status}"),
            }
        })
        .await
        .expect("loopback exchange timed out");
        assert_eq!(answer.is_ok(), kept, "{status}");
        if let Ok(answer) = answer {
            assert_eq!((answer.status, answer.body.as_str()), (401, ""));
        }
    }
}

// Plain HTTP reaches this machine and nothing else. Which hosts are this
// machine is read from the parsed URL: an IPv6 address comes in brackets, and
// a name that starts with `localhost` need not be it.
#[test]
fn test_cleartext_http_only_to_this_machine() {
    use telmoni::transport::refuse_cleartext;

    for allowed in [
        "https://telmoni.example.com/api/v1/workspace",
        "http://localhost:3000/api/v1/workspace",
        "http://127.0.0.1:3000/api/v1/workspace",
        "http://[::1]:3000/api/v1/workspace",
    ] {
        assert!(refuse_cleartext(allowed).is_ok(), "{allowed}");
    }
    for refused in [
        "http://telmoni.example.com/api/v1/workspace",
        // Not every resolver keeps a name under `.localhost` on this machine.
        "http://app.localhost:3000/api/v1/workspace",
        "http://localhost.example.com/api/v1/workspace",
        "http://127.0.0.1.example.com/api/v1/workspace",
        "http://192.168.1.10:3000/api/v1/workspace",
    ] {
        assert!(refuse_cleartext(refused).is_err(), "{refused}");
    }
}

// This machine is reached past any proxy the environment names, by the same
// reading of the host: a proxy would carry plain HTTP to it, bearer and all,
// off it in the clear. Every other host goes through the proxy, if any.
#[test]
fn test_this_machine_bypasses_any_proxy() {
    use telmoni::transport::bypasses_proxy;

    for direct in [
        "https://[::ffff:127.0.0.1]:3000/api/v1/workspace",
        "http://localhost:3000/api/v1/workspace",
        "https://localhost:3000/api/v1/workspace",
        "http://127.0.0.1:3000/api/v1/workspace",
        "http://[::1]:3000/api/v1/workspace",
    ] {
        assert!(bypasses_proxy(direct), "{direct}");
    }
    for proxied in [
        "https://telmoni.example.com/api/v1/workspace",
        "https://app.localhost:3000/api/v1/workspace",
        "http://localhost.example.com/api/v1/workspace",
        "http://127.0.0.1.example.com/api/v1/workspace",
        "https://192.168.1.10:3000/api/v1/workspace",
        "not a url",
    ] {
        assert!(!bypasses_proxy(proxied), "{proxied}");
    }
}

// Diagnostics omit URL credentials, queries, token-bearing path segments and unparseable input.
#[test]
fn test_no_secret_in_an_address_a_log_line_shows() {
    use telmoni::transport::loggable_url;

    for (url, shown) in [
        (
            "https://api.telmoni.example.com/api/v1/workspace?limit=5",
            "https://api.telmoni.example.com/api/v1/workspace",
        ),
        (
            "https://user:hunter2@proxy.example.com:8443/api/v1/workspace",
            "https://proxy.example.com:8443/api/v1/workspace",
        ),
        (
            "https://api.telmoni.example.com/api/v1/tm_4p1k3y/members",
            "https://api.telmoni.example.com/api/v1/…/members",
        ),
        (
            "https://api.telmoni.example.com/api/v1/'tm_4p1k3y'",
            "https://api.telmoni.example.com/api/v1/…",
        ),
        ("not a url/tm_4p1k3y/x", "<invalid URL>"),
        ("https://tmc_private_fixture.test/base", "https://…/base"),
        (
            "https://api.telmoni.example.com/cli/v1/tmc_s3ss10n/me",
            "https://api.telmoni.example.com/cli/v1/…/me",
        ),
    ] {
        assert_eq!(loggable_url(url), shown, "{url}");
    }
}

/// A token pasted as an endpoint cannot be logged, persisted or echoed by config commands.
#[test]
fn an_endpoint_containing_a_platform_token_is_refused() {
    use telmoni::config::{Config, ConfigKey, resolve_endpoint, set_config_value};
    let path = temp_folder().join("config.json");
    let marker = "tmc_local_test_marker";
    for url in [
        format!("https://{marker}.test"),
        format!("demo.test/site/{marker}"),
        format!("https://demo.test/{marker}/../"),
        format!("demo.test/{marker}/%2e%2e/site"),
    ] {
        let error = resolve_endpoint(Some(&url), None, &Config::default()).unwrap_err();
        assert!(!error.to_string().contains(marker));
        assert!(set_config_value(&path, ConfigKey::Endpoint, &url).is_err());
        assert!(!path.exists());
    }
    assert!(
        !telmoni::transport::refuse_cleartext(&format!("http://{marker}.test"))
            .unwrap_err()
            .to_string()
            .contains(marker)
    );
}

/// A fresh folder under the system temp directory, canonical.
fn temp_folder() -> std::path::PathBuf {
    let n = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!("telmoni-config-{}-{}", std::process::id(), n));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::canonicalize(&path).unwrap()
}

/// Where the fixtures' platform runs.
const ENDPOINT: &str = "https://telmoni.example.com";

/// `POST /cli/v1/device`'s answer, as the platform's contract has it.
const DEVICE: &str = r#"{"device_code":"dc_secret_device_code","user_code":"BCDF-GHJK","verification_uri":"https://telmoni.example.com/device","verification_uri_complete":"https://telmoni.example.com/device?code=BCDF-GHJK","expires_in":600,"interval":5}"#;

/// The session `POST /cli/v1/token` hands over once.
const TOKEN: &str =
    r#"{"access_token":"tmc_secret_session_token","token_type":"Bearer","expires_in":7776000}"#;

/// `GET /cli/v1/me`'s answer.
const ME: &str = r#"{"id":"0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f01","email":"ada@example.com","name":"Ada King","display_name":"Ada Lovelace","expires_in":7775990}"#;

/// `GET /cli/v1/workspaces`'s answer: two workspaces.
const ACME: &str = "0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f04";
const LAB: &str = "0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f05";
const WORKSPACES: &str = r#"{"workspaces":[{"id":"0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f04","name":"Acme"},{"id":"0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f05","name":"Lab"}]}"#;

/// What `/cli/v1` answers a session it does not take, with a 401.
const REFUSED: &str = r#"{"error":"A valid CLI session is required."}"#;

/// A poll's answer before the person confirmed.
const PENDING: &str = r#"{"error":"authorization_pending"}"#;

/// A store holding a session made against `ENDPOINT`.
fn signed_in_store(token: &str) -> CredentialsStore {
    let store = temp_store();
    store
        .save(&SavedSession::new(ENDPOINT.to_owned(), token.to_owned()))
        .unwrap();
    store
}

/// `telmoni login --endpoint ENDPOINT`, with no wait between polls and no
/// browser offered.
async fn log_in(transport: &impl Transport, store: &CredentialsStore) -> anyhow::Result<()> {
    telmoni::commands::login::execute(
        telmoni::commands::login::LoginArgs {
            endpoint: Some(ENDPOINT.to_owned()),
        },
        transport,
        store,
        &telmoni::config::Config::default(),
        None,
        |_| std::future::ready(()),
        |_| {},
    )
    .await
}

// With nothing naming a deployment, login signs in at the default one.
#[tokio::test]
async fn login_with_no_endpoint_named_signs_in_at_the_default() {
    use telmoni::config::DEFAULT_ENDPOINT;

    let store = temp_store();
    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE);
    transport.push_answer(200, TOKEN);
    transport.push_answer(200, ME);
    telmoni::commands::login::execute(
        telmoni::commands::login::LoginArgs { endpoint: None },
        &transport,
        &store,
        &telmoni::config::Config::default(),
        None,
        |_| std::future::ready(()),
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(store.load().unwrap().endpoint, DEFAULT_ENDPOINT);
    let requests = transport.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .all(|sent| sent.url.starts_with(DEFAULT_ENDPOINT)),
        "{requests:?}"
    );
}

/// A wait between polls that is counted in `slept`, not slept.
fn recording(
    slept: &std::cell::RefCell<Vec<u64>>,
) -> impl Fn(std::time::Duration) -> std::future::Ready<()> + '_ {
    |wait| {
        slept.borrow_mut().push(wait.as_secs());
        std::future::ready(())
    }
}

// The platform's own answers decode: a renamed or dropped field fails here,
// and a refusal reads as its message
#[tokio::test]
async fn the_platforms_answers_decode() {
    use telmoni::client::{self, DeviceStart, Person, Token};

    let start: DeviceStart = serde_json::from_str(DEVICE).unwrap();
    assert_eq!(start.user_code, "BCDF-GHJK");
    assert_eq!((start.expires_in, start.interval), (600, 5));
    let token: Token = serde_json::from_str(TOKEN).unwrap();
    assert_eq!(token.access_token, "tmc_secret_session_token");
    let person: Person = serde_json::from_str(ME).unwrap();
    assert_eq!(person.label(), "Ada Lovelace (ada@example.com)");
    for (body, label) in [
        (
            r#"{"id":"p1","email":"ada@example.com","name":"Ada King","display_name":null,"expires_in":5}"#,
            "Ada King (ada@example.com)",
        ),
        (
            r#"{"id":"p1","email":"ada@example.com","name":null,"display_name":"  ","expires_in":5}"#,
            "ada@example.com",
        ),
        (
            r#"{"id":"p1","email":null,"name":null,"display_name":"Ada","expires_in":5}"#,
            "Ada",
        ),
        (
            r#"{"id":"p1","email":null,"name":null,"display_name":null,"expires_in":5}"#,
            "p1",
        ),
    ] {
        let person: Person = serde_json::from_str(body).unwrap();
        assert_eq!(person.label(), label, "{body}");
    }

    let transport = MockTransport::new();
    transport.push_answer(200, WORKSPACES);
    let workspaces = client::workspaces(&transport, ENDPOINT, "tmc_t")
        .await
        .unwrap();
    assert_eq!(
        workspaces.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
        [ACME, LAB]
    );

    let refused = parse_lane_error(&LaneAnswer {
        status: 401,
        content_type: Some("application/json".to_string()),
        body: REFUSED.to_string(),
    });
    assert_eq!(refused.status, 401);
    assert_eq!(refused.message, "A valid CLI session is required.");
}

// Signing in polls at the platform's pace: a pending answer waits the same
// interval again, slow_down adds five seconds, and the session comes back
// once; the device code travels only in the poll's body
#[tokio::test]
async fn sign_in_waits_for_the_person() {
    use std::cell::RefCell;
    use telmoni::auth::device;

    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE);
    transport.push_answer(400, PENDING);
    transport.push_answer(400, r#"{"error":"slow_down"}"#);
    transport.push_answer(200, TOKEN);
    let slept = RefCell::new(Vec::new());
    let shown = RefCell::new(None);

    let token = device::sign_in(&transport, ENDPOINT, recording(&slept), |start| {
        *shown.borrow_mut() = Some(start.user_code.clone());
    })
    .await
    .unwrap();

    assert_eq!(token.access_token, "tmc_secret_session_token");
    assert_eq!(*slept.borrow(), [5, 5, 10]);
    assert_eq!(shown.borrow().as_deref(), Some("BCDF-GHJK"));
    let requests = transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0].method, reqwest::Method::POST);
    assert_eq!(requests[0].url, "https://telmoni.example.com/cli/v1/device");
    assert_eq!(
        (requests[0].bearer.as_deref(), requests[0].body.as_deref()),
        (None, None)
    );
    for poll in &requests[1..] {
        assert_eq!(poll.url, "https://telmoni.example.com/cli/v1/token");
        assert_eq!(poll.bearer, None);
        let body: serde_json::Value = serde_json::from_str(poll.body.as_deref().unwrap()).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"device_code": "dc_secret_device_code"})
        );
    }
}

// Refusal and expiry end sign-in, with no wait for a poll that would be too late.
#[tokio::test]
async fn a_sign_in_that_is_refused_or_runs_out() {
    use std::cell::RefCell;
    use telmoni::auth::device::{self, CODE_EXPIRED};

    let no_wait = |_| std::future::ready(());
    for (answer, message) in [
        (
            r#"{"error":"access_denied"}"#,
            "the sign-in was cancelled, or withdrawn, in the browser",
        ),
        (r#"{"error":"expired_token"}"#, CODE_EXPIRED),
        (r#"{"error":"invalid_grant"}"#, CODE_EXPIRED),
    ] {
        let transport = MockTransport::new();
        transport.push_answer(200, DEVICE);
        transport.push_answer(400, answer);
        let err = device::sign_in(&transport, ENDPOINT, no_wait, |_| {})
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), message);
    }

    let transport = MockTransport::new();
    transport.push_answer(
        200,
        DEVICE.replace("\"expires_in\":600", "\"expires_in\":10"),
    );
    transport.push_answer(400, PENDING);
    let slept = RefCell::new(Vec::new());
    let err = device::sign_in(&transport, ENDPOINT, recording(&slept), |_| {})
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), CODE_EXPIRED);
    assert_eq!(transport.requests.lock().unwrap().len(), 2);
    assert_eq!(*slept.borrow(), [5]);
}

// login tells the person to open the plain address and type the code: the
// address with the code in it is never shown, and nothing the platform sends
// can put a control character on the terminal
#[test]
fn login_shows_the_plain_address_and_never_the_prefilled_link() {
    use telmoni::client::DeviceStart;
    use telmoni::commands::login::prompt;

    let start: DeviceStart = serde_json::from_str(DEVICE).unwrap();
    assert_eq!(
        prompt(&start),
        "To sign in, open https://telmoni.example.com/device and enter the code BCDF-GHJK."
    );
    let hostile: DeviceStart =
        serde_json::from_str(&DEVICE.replace("BCDF-GHJK\"", "BC\\u001b[2JDF\"")).unwrap();
    let shown = prompt(&hostile);
    assert!(!shown.chars().any(char::is_control), "{shown:?}");
    let disguised: DeviceStart =
        serde_json::from_str(&DEVICE.replace("BCDF-GHJK\"", "BC\\u202eDF\\u200b-GH\\u2066JK\""))
            .unwrap();
    assert!(prompt(&disguised).ends_with("enter the code BCDF-GHJK."));
    // The marks the platform's names refuse are gone too.
    let marked: DeviceStart = serde_json::from_str(&DEVICE.replace(
        "BCDF-GHJK\"",
        "BC\\u061cDF-\\u206aGH\\ufff9J\\udb40\\udc01K\"",
    ))
    .unwrap();
    assert!(prompt(&marked).ends_with("enter the code BCDF-GHJK."));
}

// login saves the new session, ends the one it replaces at that session's own
// endpoint, and names who signed in; a refused sign-in saves nothing and keeps
// the old session
#[tokio::test]
async fn login_saves_the_session_and_ends_the_one_it_replaces() {
    let store = temp_store();
    store
        .save(&SavedSession::new(
            "https://old.example.com".to_owned(),
            "tmc_old".to_owned(),
        ))
        .unwrap();
    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE);
    transport.push_answer(200, TOKEN);
    transport.push_answer(204, "");
    transport.push_answer(200, ME);
    log_in(&transport, &store).await.unwrap();

    let saved = store.load().unwrap();
    assert_eq!(saved.token, "tmc_secret_session_token");
    assert_eq!(saved.endpoint, ENDPOINT);
    {
        let requests = transport.requests.lock().unwrap();
        let calls: Vec<_> = requests
            .iter()
            .map(|r| (r.url.as_str(), r.bearer.as_deref()))
            .collect();
        assert_eq!(
            calls,
            [
                ("https://telmoni.example.com/cli/v1/device", None),
                ("https://telmoni.example.com/cli/v1/token", None),
                ("https://old.example.com/cli/v1/logout", Some("tmc_old")),
                (
                    "https://telmoni.example.com/cli/v1/me",
                    Some("tmc_secret_session_token")
                ),
            ]
        );
    }

    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE);
    transport.push_answer(400, r#"{"error":"access_denied"}"#);
    assert!(log_in(&transport, &store).await.is_err());
    assert_eq!(store.load().unwrap().token, "tmc_secret_session_token");
    assert_eq!(transport.requests.lock().unwrap().len(), 2);
}

/// A session saved while the person was confirming is the one login replaces and ends.
#[tokio::test]
async fn login_ends_the_session_saved_while_it_waited() {
    struct Interrupted<'a> {
        store: &'a CredentialsStore,
        inner: MockTransport,
    }
    impl Transport for Interrupted<'_> {
        async fn send(&self, request: LaneRequest) -> anyhow::Result<LaneAnswer> {
            if request.url.ends_with("/cli/v1/token") {
                self.store.save(&SavedSession::new(
                    "https://other.example.com".into(),
                    "tmc_meanwhile".into(),
                ))?;
            }
            self.inner.send(request).await
        }
    }
    let store = signed_in_store("tmc_old");
    let transport = Interrupted {
        store: &store,
        inner: MockTransport::new(),
    };
    transport.inner.push_answer(200, DEVICE);
    transport.inner.push_answer(200, TOKEN);
    transport.inner.push_answer(204, "");
    transport.inner.push_answer(200, ME);
    log_in(&transport, &store).await.unwrap();

    assert_eq!(store.load().unwrap().token, "tmc_secret_session_token");
    let requests = transport.inner.requests.lock().unwrap();
    let ended: Vec<_> = requests
        .iter()
        .filter(|r| r.url.ends_with("/cli/v1/logout"))
        .map(|r| (r.url.as_str(), r.bearer.as_deref()))
        .collect();
    assert_eq!(
        ended,
        [(
            "https://other.example.com/cli/v1/logout",
            Some("tmc_meanwhile")
        )]
    );
}

// What status prints: who is signed in, where, the workspace chosen and when
// the session ends, in text or one JSON object; it asks with the session
#[tokio::test]
async fn status_says_who_is_signed_in() {
    use telmoni::client::Person;
    use telmoni::commands::status::{self, render};
    use telmoni::config::Config;

    let person: Person = serde_json::from_str(ME).unwrap();
    assert_eq!(
        render(
            false,
            &person,
            "https://user:pw@telmoni.example.com",
            Some(ACME)
        ),
        format!(
            "Signed in as Ada Lovelace (ada@example.com)\nEndpoint: https://telmoni.example.com\nWorkspace: {ACME}\nSession: ends in 90 days"
        )
    );
    let soon = Person {
        expires_in: 3600,
        ..person.clone()
    };
    assert!(render(false, &soon, ENDPOINT, None).ends_with(
        "Workspace: none chosen; telmoni workspaces lists yours\nSession: ends within the hour"
    ));
    for (seconds, ends) in [
        (86_400, "ends in 24 hours"),
        (129_600, "ends in 36 hours"),
        (172_800, "ends in 2 days"),
        (216_000, "ends in 3 days"),
        (5_400, "ends in 2 hours"),
    ] {
        let left = Person {
            expires_in: seconds,
            ..person.clone()
        };
        assert!(
            render(false, &left, ENDPOINT, None).ends_with(ends),
            "{seconds}"
        );
    }
    let json: serde_json::Value =
        serde_json::from_str(&render(true, &person, ENDPOINT, None)).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "person": {"id": "0192f3a1-7c2e-7b4d-9a61-3c5e8f0d2f01", "email": "ada@example.com", "name": "Ada King", "displayName": "Ada Lovelace"},
            "endpoint": ENDPOINT,
            "workspace": null,
            "expiresIn": 7775990,
        })
    );

    let store = signed_in_store("tmc_saved");
    let transport = MockTransport::new();
    transport.push_answer(200, ME);
    status::execute(
        status::StatusArgs { json: false },
        &transport,
        &store,
        &Config::default(),
        None,
    )
    .await
    .unwrap();
    let requests = transport.requests.lock().unwrap();
    assert_eq!(requests[0].url, "https://telmoni.example.com/cli/v1/me");
    assert_eq!(requests[0].bearer.as_deref(), Some("tmc_saved"));
}

// A 401 is the session gone: its saved copy goes and the command exits as
// signed out; a 5xx or no answer keeps it, since the session may stand
#[tokio::test]
async fn a_refused_session_ends_and_other_failures_keep_it() {
    use telmoni::auth::SessionEnded;
    use telmoni::commands::status;
    use telmoni::config::Config;

    let run = |transport: MockTransport, store: CredentialsStore| async move {
        let result = status::execute(
            status::StatusArgs { json: false },
            &transport,
            &store,
            &Config::default(),
            None,
        )
        .await;
        (result, store)
    };

    let transport = MockTransport::new();
    transport.push_answer(401, REFUSED);
    let (result, store) = run(transport, signed_in_store("tmc_gone")).await;
    let err = result.unwrap_err();
    assert!(err.is::<SessionEnded>());
    assert_eq!(
        err.to_string(),
        "Your session has ended. Sign in again with telmoni login --endpoint https://telmoni.example.com."
    );
    assert!(store.load().is_none());

    let transport = MockTransport::new();
    transport.push_answer(500, r#"{"error":"The request could not be completed."}"#);
    let (result, store) = run(transport, signed_in_store("tmc_kept")).await;
    assert_eq!(
        result.unwrap_err().to_string(),
        "The request could not be completed."
    );
    assert_eq!(store.load().unwrap().token, "tmc_kept");

    let transport = MockTransport::new();
    transport.push_error(anyhow::anyhow!(
        "request to https://telmoni.example.com failed"
    ));
    let (result, store) = run(transport, signed_in_store("tmc_kept")).await;
    assert!(result.is_err());
    assert_eq!(store.load().unwrap().token, "tmc_kept");
}

// logout ends the session on the platform, then deletes the saved copy; with
// none saved it sends nothing; when the platform cannot end it, the copy goes
// all the same and the command says the session stands
#[tokio::test]
async fn logout_ends_the_session_then_deletes_it() {
    use telmoni::commands::logout;

    let store = signed_in_store("tmc_saved");
    let transport = MockTransport::new();
    transport.push_answer(204, "");
    logout::execute(&transport, &store).await.unwrap();
    assert!(store.load().is_none());
    {
        let requests = transport.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, reqwest::Method::POST);
        assert_eq!(requests[0].url, "https://telmoni.example.com/cli/v1/logout");
        assert_eq!(requests[0].bearer.as_deref(), Some("tmc_saved"));
    }

    let transport = MockTransport::new();
    logout::execute(&transport, &store).await.unwrap();
    assert!(transport.requests.lock().unwrap().is_empty());

    let store = signed_in_store("tmc_saved");
    let transport = MockTransport::new();
    transport.push_answer(503, "upstream down");
    let err = logout::execute(&transport, &store)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.starts_with("signed out here, but the platform did not end the session"),
        "{err}"
    );
    assert!(err.contains("Privacy page"), "{err}");
    assert!(store.load().is_none());
}

/// A signed-out file-only logout needs no writable configuration directory.
#[tokio::test]
async fn signed_out_logout_creates_no_credential_directory_or_lock() {
    use telmoni::commands::logout;

    let root = temp_folder();
    let directory = root.join("telmoni");
    let store = CredentialsStore::new(directory.join("credentials.json"));
    let transport = MockTransport::new();
    logout::execute(&transport, &store).await.unwrap();
    assert!(!directory.exists());

    std::fs::create_dir(&directory).unwrap();
    logout::execute(&transport, &store).await.unwrap();
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 0);
    assert!(transport.requests.lock().unwrap().is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

/// Logout distinguishes an already removed login from one it can no longer identify after the request.
#[tokio::test]
async fn logout_rechecks_a_credential_that_disappears_or_becomes_unreadable() {
    use telmoni::commands::logout;

    #[derive(Clone, Copy)]
    enum Change {
        Remove,
        Directory,
        Malformed,
    }
    struct Changing<'a> {
        store: &'a CredentialsStore,
        change: Change,
        status: u16,
    }
    impl Transport for Changing<'_> {
        async fn send(&self, request: LaneRequest) -> anyhow::Result<LaneAnswer> {
            assert_eq!(request.method, reqwest::Method::POST);
            assert_eq!(request.url, format!("{ENDPOINT}/cli/v1/logout"));
            assert_eq!(request.bearer.as_deref(), Some("tmc_before"));
            std::fs::remove_file(&self.store.path)?;
            match self.change {
                Change::Remove => {}
                Change::Directory => {
                    std::fs::create_dir(&self.store.path)?;
                    std::fs::write(self.store.path.join("held"), "fixture")?;
                }
                Change::Malformed => std::fs::write(&self.store.path, "malformed fixture")?,
            }
            Ok(LaneAnswer {
                status: self.status,
                content_type: None,
                body: if self.status == 503 {
                    r#"{"error":"upstream unavailable"}"#.into()
                } else {
                    String::new()
                },
            })
        }
    }
    for (change, status) in [
        (Change::Remove, 204),
        (Change::Directory, 204),
        (Change::Malformed, 204),
        (Change::Malformed, 503),
    ] {
        let store = signed_in_store("tmc_before");
        let transport = Changing {
            store: &store,
            change,
            status,
        };
        let result = logout::execute(&transport, &store).await;
        match change {
            Change::Remove => {
                result.unwrap();
                assert!(!store.path.exists());
            }
            Change::Directory | Change::Malformed => {
                let error = result.unwrap_err().to_string();
                assert!(
                    error.contains("could not verify the saved login in the credentials file"),
                    "{error}"
                );
                if status == 204 {
                    assert!(
                        error.contains("the platform ended the session used for this request"),
                        "{error}"
                    );
                } else {
                    assert!(error.contains("upstream unavailable"), "{error}");
                    assert!(error.contains("Privacy page"), "{error}");
                    assert!(!error.contains("the platform ended the session"), "{error}");
                }
                assert!(!error.contains("tmc_before") && !error.contains("malformed fixture"));
                if matches!(change, Change::Directory) {
                    assert!(store.path.join("held").is_file());
                    std::fs::remove_dir_all(&store.path).unwrap();
                } else {
                    assert_eq!(
                        std::fs::read_to_string(&store.path).unwrap(),
                        "malformed fixture"
                    );
                    std::fs::remove_file(&store.path).unwrap();
                }
            }
        }
    }
}

/// A replacement saved during logout stays signed in, even when the old request fails.
#[tokio::test]
async fn logout_keeps_the_session_saved_while_it_waited() {
    use telmoni::commands::logout;
    struct Replacing<'a> {
        store: &'a CredentialsStore,
        status: u16,
    }
    impl Transport for Replacing<'_> {
        async fn send(&self, request: LaneRequest) -> anyhow::Result<LaneAnswer> {
            assert_eq!(request.bearer.as_deref(), Some("tmc_previous"));
            self.store.save(&SavedSession::new(
                ENDPOINT.into(),
                "tmc_replacement".into(),
            ))?;
            Ok(LaneAnswer {
                status: self.status,
                content_type: None,
                body: String::new(),
            })
        }
    }
    for status in [204, 503] {
        let store = signed_in_store("tmc_previous");
        let transport = Replacing {
            store: &store,
            status,
        };
        let result = logout::execute(&transport, &store).await;
        assert_eq!(result.is_ok(), status == 204);
        assert_eq!(store.load().unwrap().token, "tmc_replacement");
    }
}

// workspaces lists the person's workspaces, one a line, the chosen one
// marked, and asks with the session
#[tokio::test]
async fn workspaces_lists_them_and_marks_the_chosen_one() {
    use telmoni::client;
    use telmoni::commands::workspaces::{self, render};
    use telmoni::config::Config;

    let transport = MockTransport::new();
    transport.push_answer(200, WORKSPACES);
    let listed = client::workspaces(&transport, ENDPOINT, "tmc_t")
        .await
        .unwrap();
    assert_eq!(
        render(&listed, Some(ACME)),
        format!("* {ACME}  Acme\n  {LAB}  Lab")
    );
    assert_eq!(
        render(&listed, None),
        format!("  {ACME}  Acme\n  {LAB}  Lab")
    );
    assert_eq!(
        render(&[], None),
        "No workspaces yet: create one in the console, or ask to be added to one."
    );

    let store = signed_in_store("tmc_saved");
    let transport = MockTransport::new();
    transport.push_answer(200, WORKSPACES);
    workspaces::execute(&transport, &store, &Config::default())
        .await
        .unwrap();
    let requests = transport.requests.lock().unwrap();
    assert_eq!(
        requests[0].url,
        "https://telmoni.example.com/cli/v1/workspaces"
    );
    assert_eq!(requests[0].bearer.as_deref(), Some("tmc_saved"));
}

/// Concurrent commands preserve each addition to the same config file.
#[test]
fn concurrent_additions_share_the_configuration() {
    let dir = temp_folder();
    let path = dir.join("config.json");
    let barrier = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        for i in 0..8 {
            let (path, barrier) = (&path, &barrier);
            scope.spawn(move || {
                barrier.wait();
                assert!(telmoni::config::add_agent(path, &format!("worker-{i}")).unwrap());
            });
        }
    });
    assert_eq!(telmoni::config::load_config(&path).unwrap().agents.len(), 8);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Crash recovery must leave unrelated backups intact, even when the update fails.
#[test]
fn config_cleanup_only_removes_temporary_files_named_by_the_writer() {
    let dir = temp_folder();
    let path = dir.join("config.json");
    let stale = dir.join(".config.json.4242.tmp");
    let backups = ["backup", "", "0", "+42", "0042", "42.old", "4294967296"]
        .map(|name| dir.join(format!(".config.json.{name}.tmp")));
    for contents in ["{", "{}"] {
        std::fs::write(&path, contents).unwrap();
        std::fs::write(&stale, "interrupted").unwrap();
        for backup in &backups {
            std::fs::write(backup, "keep").unwrap();
        }
        let update = telmoni::config::add_agent(&path, "worker");
        assert_eq!(update.is_ok(), contents == "{}");
        assert!(!stale.exists());
        for backup in &backups {
            assert_eq!(
                std::fs::read_to_string(backup).as_deref().ok(),
                Some("keep"),
                "{backup:?}"
            );
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A config file that cannot be read is an error, and the update that read it frees its lock.
#[test]
fn a_configuration_read_error_is_reported_and_releases_the_writer_lock() {
    use telmoni::config::{add_agent, load_config};

    let dir = temp_folder();
    let path = dir.join("config.json");
    std::fs::write(&path, b"{").unwrap();
    #[cfg(unix)]
    assert!(load_config(&path.join("nested")).is_err());
    assert!(load_config(&path).is_err());
    assert!(add_agent(&path, "worker").is_err());
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .open(path.with_added_extension("lock"))
        .unwrap();
    lock.try_lock().unwrap();
    drop(lock);
    std::fs::remove_dir_all(dir).unwrap();
}

// Unknown settings survive a read, and a refused choice preserves the previous ID.
#[test]
fn test_configuration_file() {
    use telmoni::config::{ConfigKey, get_config_value, load_config, set_config_value};

    let path = temp_folder().join("config.json");
    assert_eq!(get_config_value(&path, ConfigKey::Workspace).unwrap(), None);
    set_config_value(&path, ConfigKey::Endpoint, "https://telmoni.example.com").unwrap();
    set_config_value(&path, ConfigKey::OutputFormat, "json").unwrap();
    set_config_value(&path, ConfigKey::Workspace, ACME).unwrap();
    assert_eq!(
        get_config_value(&path, ConfigKey::Workspace)
            .unwrap()
            .as_deref(),
        Some(ACME)
    );
    assert_eq!(
        get_config_value(&path, ConfigKey::Endpoint)
            .unwrap()
            .as_deref(),
        Some("https://telmoni.example.com")
    );
    for bad in [
        "Acme",
        "acme/web",
        "a--b",
        "",
        &ACME.to_uppercase(),
        &ACME.replace('-', ""),
        &format!("{{{ACME}}}"),
        &format!("urn:uuid:{ACME}"),
        &format!(" {ACME} "),
        &ACME.replace('f', "g"),
    ] {
        assert!(
            set_config_value(&path, ConfigKey::Workspace, bad).is_err(),
            "{bad}"
        );
    }
    assert_eq!(
        get_config_value(&path, ConfigKey::Workspace)
            .unwrap()
            .as_deref(),
        Some(ACME)
    );

    std::fs::write(
        &path,
        r#"{"endpoint":"https://telmoni.example.com","unknown":"not read","nested":{"ab":true}}"#,
    )
    .unwrap();
    let config = load_config(&path).unwrap();
    assert_eq!(
        config.endpoint.as_deref(),
        Some("https://telmoni.example.com")
    );
    assert_eq!(config.workspace, None);
}

// Debug never prints a secret, whichever struct holds it: the saved session,
// a request's bearer and body, an answer echoed back, the device code and
// the session handed over. What is not secret still shows.
#[test]
fn test_debug_never_prints_a_secret() {
    use telmoni::client::{DeviceStart, Token};

    let saved = SavedSession::new(
        "https://telmoni.example.com".to_string(),
        "tmc_secret_token".to_string(),
    );
    let request = LaneRequest {
        method: reqwest::Method::POST,
        url: "https://telmoni.example.com/cli/v1/token".to_string(),
        bearer: Some("tmc_secret_token".to_string()),
        body: Some(r#"{"device_code":"dc_secret_device_code"}"#.to_string()),
    };
    let answer = LaneAnswer {
        status: 200,
        content_type: Some("application/json; trace=synthetic-header-marker".to_string()),
        body: r#"{"authorization":"Bearer tmc_secret_token"}"#.to_string(),
    };
    let start: DeviceStart = serde_json::from_str(DEVICE).unwrap();
    let token: Token = serde_json::from_str(TOKEN).unwrap();

    let printed = [
        format!("{saved:#?}"),
        format!("{request:?}"),
        format!("{answer:?}"),
        format!("{start:?}"),
        format!("{token:?}"),
    ];
    assert!(!printed[2].contains("synthetic-header-marker"));
    assert!(printed[2].contains("200"));
    for out in &printed {
        for secret in [
            "tmc_secret_token",
            "dc_secret_device_code",
            "tmc_secret_session_token",
        ] {
            assert!(!out.contains(secret), "{secret} printed in {out}");
        }
        assert!(out.contains("<redacted>"), "{out}");
    }
    assert!(
        printed[0].contains("https://telmoni.example.com"),
        "{}",
        printed[0]
    );
    assert!(
        printed[1].contains("https://telmoni.example.com/cli/v1/token"),
        "{}",
        printed[1]
    );
    assert!(printed[3].contains("BCDF-GHJK"), "{}", printed[3]);
}

// A poll that gets no answer, or a 5xx, doubles the wait and asks again,
// since the person may have confirmed already; a code that runs out after
// such polls says what they last met
#[tokio::test]
async fn a_poll_that_goes_unanswered_backs_off() {
    use std::cell::RefCell;
    use telmoni::auth::device::{self, CODE_EXPIRED};

    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE);
    transport.push_error(anyhow::anyhow!(
        "timed out waiting for https://telmoni.example.com/cli/v1/token"
    ));
    transport.push_answer(503, r#"{"error":"The request could not be completed."}"#);
    transport.push_answer(400, PENDING);
    transport.push_answer(200, TOKEN);
    let slept = RefCell::new(Vec::new());
    let token = device::sign_in(&transport, ENDPOINT, recording(&slept), |_| {})
        .await
        .unwrap();
    assert_eq!(token.access_token, "tmc_secret_session_token");
    assert_eq!(*slept.borrow(), [5, 10, 20, 20]);

    let transport = MockTransport::new();
    transport.push_answer(
        200,
        DEVICE.replace("\"expires_in\":600", "\"expires_in\":16"),
    );
    transport.push_error(anyhow::anyhow!(
        "request to https://telmoni.example.com failed: refused"
    ));
    transport.push_answer(502, "bad gateway");
    let err = device::sign_in(&transport, ENDPOINT, |_| std::future::ready(()), |_| {})
        .await
        .unwrap_err()
        .to_string();
    assert!(err.starts_with(CODE_EXPIRED), "{err}");
    assert!(
        err.contains("a poll went unanswered (request failed (502)"),
        "{err}"
    );
    assert!(err.contains("Privacy page"), "{err}");

    // The platform made the session, but its answer was lost: the retry
    // finds the code gone, and the person hears a session may exist.
    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE);
    transport.push_error(anyhow::anyhow!(
        "timed out waiting for https://telmoni.example.com/cli/v1/token"
    ));
    transport.push_answer(400, r#"{"error":"invalid_grant"}"#);
    let err = device::sign_in(&transport, ENDPOINT, |_| std::future::ready(()), |_| {})
        .await
        .unwrap_err()
        .to_string();
    assert!(err.starts_with(CODE_EXPIRED), "{err}");
    assert!(err.contains("a session may have been made"), "{err}");
}

// login is done once the session is saved: a replaced session the platform
// cannot end, or a name it cannot read, is a note, not a failure
#[tokio::test]
async fn login_is_done_once_the_session_is_saved() {
    let store = signed_in_store("tmc_old");
    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE);
    transport.push_answer(200, TOKEN);
    transport.push_answer(500, r#"{"error":"The request could not be completed."}"#);
    transport.push_answer(500, r#"{"error":"The request could not be completed."}"#);
    log_in(&transport, &store).await.unwrap();
    assert_eq!(store.load().unwrap().token, "tmc_secret_session_token");
}

// A session that cannot be saved is ended at once: nobody would hold it
#[tokio::test]
async fn a_session_that_cannot_be_saved_is_ended() {
    let blocker = temp_folder().join("a-file");
    std::fs::write(&blocker, "not a directory").unwrap();
    let store = CredentialsStore::new(blocker.join("credentials.json"));
    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE);
    transport.push_answer(200, TOKEN);
    transport.push_answer(204, "");
    let result = log_in(&transport, &store).await;
    assert!(result.is_err());
    let requests = transport.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[2].url, "https://telmoni.example.com/cli/v1/logout");
    assert_eq!(
        requests[2].bearer.as_deref(),
        Some("tmc_secret_session_token")
    );
}

// Signing in again needs no endpoint named: the saved session's serves
#[tokio::test]
async fn login_signs_in_again_where_the_saved_session_was() {
    use telmoni::commands::login;
    use telmoni::config::Config;

    let store = signed_in_store("tmc_old");
    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE);
    transport.push_answer(200, TOKEN);
    transport.push_answer(204, "");
    transport.push_answer(200, ME);
    login::execute(
        login::LoginArgs { endpoint: None },
        &transport,
        &store,
        &Config::default(),
        None,
        |_| std::future::ready(()),
        |_| {},
    )
    .await
    .unwrap();
    let requests = transport.requests.lock().unwrap();
    assert_eq!(requests[0].url, "https://telmoni.example.com/cli/v1/device");
}

// A 401 deletes the saved session only while it is still the one refused: a
// session another command saved meanwhile stays; workspaces reads it as status
// does
#[tokio::test]
async fn a_401_ends_only_the_session_it_refused() {
    use telmoni::auth::SessionEnded;
    use telmoni::commands::{or_session_ended, workspaces};
    use telmoni::config::Config;
    use telmoni::transport::LaneError;

    let refusal = || {
        Err::<(), _>(anyhow::Error::from(LaneError {
            status: 401,
            message: "A valid CLI session is required.".to_owned(),
        }))
    };
    let store = signed_in_store("tmc_new");
    let stale = SavedSession::new(ENDPOINT.to_owned(), "tmc_old".to_owned());
    assert!(
        or_session_ended(refusal(), &store, &stale)
            .unwrap_err()
            .is::<SessionEnded>()
    );
    assert_eq!(store.load().unwrap().token, "tmc_new");
    let other = SavedSession::new("https://other.example".into(), "tmc_new".into());
    assert!(
        or_session_ended(refusal(), &store, &other)
            .unwrap_err()
            .is::<SessionEnded>()
    );
    assert_eq!(store.load().unwrap().token, "tmc_new");
    let current = store.load().unwrap();
    assert!(or_session_ended(refusal(), &store, &current).is_err());
    assert!(store.load().is_none());

    let store = signed_in_store("tmc_gone");
    let transport = MockTransport::new();
    transport.push_answer(401, REFUSED);
    let err = workspaces::execute(&transport, &store, &Config::default())
        .await
        .unwrap_err();
    assert!(err.is::<SessionEnded>(), "{err}");
    assert!(store.load().is_none());
}

// A session the platform refuses right after handing it over, as Privacy's
// sign-out of the others does, ends: the command exits as signed out
#[tokio::test]
async fn a_session_refused_at_once_ends_the_login() {
    use telmoni::auth::SessionEnded;

    let store = temp_store();
    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE);
    transport.push_answer(200, TOKEN);
    transport.push_answer(401, REFUSED);
    let err = log_in(&transport, &store).await.unwrap_err();
    assert!(err.is::<SessionEnded>(), "{err}");
    assert!(store.load().is_none());
}

// An answer clears the warning, and backoff preserves the platform's polling interval.
#[tokio::test]
async fn an_answer_clears_the_unanswered_warning_and_waits_cap_at_a_minute() {
    use std::cell::RefCell;
    use telmoni::auth::device::{self, CODE_EXPIRED};

    let transport = MockTransport::new();
    transport.push_answer(
        200,
        DEVICE.replace("\"expires_in\":600", "\"expires_in\":300"),
    );
    transport.push_answer(503, r#"{"error":"The request could not be completed."}"#);
    transport.push_answer(429, r#"{"error":"Too many requests."}"#);
    transport.push_answer(408, "timeout");
    transport.push_answer(503, "down");
    transport.push_answer(400, PENDING);
    transport.push_answer(400, r#"{"error":"expired_token"}"#);
    let slept = RefCell::new(Vec::new());
    let err = device::sign_in(&transport, ENDPOINT, recording(&slept), |_| {})
        .await
        .unwrap_err()
        .to_string();
    assert_eq!(
        err, CODE_EXPIRED,
        "no warning after an answer about the code"
    );
    assert_eq!(*slept.borrow(), [5, 10, 20, 40, 60, 60]);

    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE.replace("\"interval\":5", "\"interval\":58"));
    transport.push_answer(400, r#"{"error":"slow_down"}"#);
    transport.push_answer(400, r#"{"error":"slow_down"}"#);
    transport.push_answer(503, "down");
    transport.push_answer(200, TOKEN);
    let slept = RefCell::new(Vec::new());
    device::sign_in(&transport, ENDPOINT, recording(&slept), |_| {})
        .await
        .unwrap();
    assert_eq!(
        *slept.borrow(),
        [58, 63, 68, 68],
        "each slow_down adds five seconds and a failed poll preserves that wait"
    );

    // Silence never cuts the wait below the interval the platform first set.
    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE.replace("\"interval\":5", "\"interval\":90"));
    transport.push_answer(503, "down");
    transport.push_answer(200, TOKEN);
    let slept = RefCell::new(Vec::new());
    device::sign_in(&transport, ENDPOINT, recording(&slept), |_| {})
        .await
        .unwrap();
    assert_eq!(*slept.borrow(), [90, 90]);
}

// A session that cannot be saved says why, whether it was ended, and when it
// could not be, where to sign it out
#[tokio::test]
async fn a_session_that_cannot_be_saved_says_whether_it_was_ended() {
    let blocker = temp_folder().join("a-file");
    std::fs::write(&blocker, "not a directory").unwrap();
    let store = CredentialsStore::new(blocker.join("credentials.json"));
    for (logout, said) in [
        (204, "the new session was ended"),
        (503, "could not be ended either"),
    ] {
        let transport = MockTransport::new();
        transport.push_answer(200, DEVICE);
        transport.push_answer(200, TOKEN);
        transport.push_answer(logout, r#"{"error":"down"}"#);
        let err = log_in(&transport, &store).await.unwrap_err();
        // As `main` shows it: the one message, the system's reason in it.
        let shown = err.to_string();
        assert!(shown.contains(said), "{shown}");
        assert!(
            shown.contains("a-file"),
            "the path it could not save to: {shown}"
        );
        if logout == 503 {
            assert!(shown.contains("telmoni.example.com"), "{shown}");
            assert!(shown.contains("Privacy page"), "{shown}");
        }
        assert!(!shown.contains("tmc_secret_session_token"), "{shown}");
    }
}

/// Logout reports failure to remove an unreadable copy.
#[tokio::test]
async fn logout_reports_failure_to_remove_an_unreadable_copy() {
    use telmoni::commands::logout;

    let store = signed_in_store("tmc_saved");
    std::fs::remove_file(&store.path).unwrap();
    std::fs::create_dir(&store.path).unwrap();
    std::fs::write(store.path.join("held"), "x").unwrap();
    let transport = MockTransport::new();
    assert!(store.load().is_none());
    let err = logout::execute(&transport, &store).await.unwrap_err();
    assert!(
        err.to_string().contains("deleting the credentials file"),
        "{err}"
    );
    assert!(store.path.join("held").exists());
    assert!(transport.requests.lock().unwrap().is_empty());
}

// The browser is offered only the sign-in page on the endpoint's own site,
// over http or https, as parsed: a platform that points elsewhere, at a file
// or another scheme, or that hides a user in the address, gets nothing opened
#[test]
fn the_browser_is_offered_only_the_endpoints_own_page() {
    use telmoni::commands::login::own_page;

    for (endpoint, address, opened) in [
        (
            "https://telmoni.example.com",
            "https://telmoni.example.com/device",
            Some("https://telmoni.example.com/device"),
        ),
        (
            "https://telmoni.example.com",
            "https://telmoni.example.com:443/device",
            Some("https://telmoni.example.com/device"),
        ),
        (
            "http://127.0.0.1:3000",
            "http://127.0.0.1:3000/device",
            Some("http://127.0.0.1:3000/device"),
        ),
        (
            "https://telmoni.example.com",
            " https://telmoni.example.com\\device ",
            Some("https://telmoni.example.com/device"),
        ),
        (
            "https://telmoni.example.com",
            "https://evil.example.com/device",
            None,
        ),
        (
            "https://telmoni.example.com",
            "https://telmoni.example.com@evil.example.com/device",
            None,
        ),
        (
            "https://telmoni.example.com",
            "https://user@telmoni.example.com/device",
            None,
        ),
        (
            "https://telmoni.example.com",
            "http://telmoni.example.com/device",
            None,
        ),
        (
            "https://telmoni.example.com",
            "https://telmoni.example.com:8443/device",
            None,
        ),
        (
            "https://telmoni.example.com/team",
            "https://telmoni.example.com/team/device",
            Some("https://telmoni.example.com/team/device"),
        ),
        (
            "https://telmoni.example.com",
            "https://telmoni.example.com/device?code=BCDF-GHJK",
            None,
        ),
        ("https://telmoni.example.com", "file:///etc/passwd", None),
        ("https://telmoni.example.com", "javascript:alert(1)", None),
        ("https://telmoni.example.com", "not a url", None),
        ("not a url", "https://telmoni.example.com/device", None),
    ] {
        assert_eq!(
            own_page(endpoint, address).as_deref(),
            opened,
            "{endpoint} {address}"
        );
    }
}

// login offers the browser the plain address, once, and only when it is the
// endpoint's own; the person's terminal is main's to ask, not login's
#[tokio::test]
async fn login_offers_the_browser_only_the_plain_address() {
    use std::cell::RefCell;
    use telmoni::commands::login;
    use telmoni::config::Config;

    for (device, offered) in [
        (
            DEVICE.to_owned(),
            vec!["https://telmoni.example.com/device".to_owned()],
        ),
        (
            DEVICE.replace(
                "\"verification_uri\":\"https://telmoni.example.com/device\"",
                "\"verification_uri\":\"https://evil.example.com/device\"",
            ),
            vec![],
        ),
    ] {
        let transport = MockTransport::new();
        transport.push_answer(200, device);
        transport.push_answer(200, TOKEN);
        transport.push_answer(200, ME);
        let seen = RefCell::new(Vec::new());
        login::execute(
            login::LoginArgs {
                endpoint: Some(ENDPOINT.to_owned()),
            },
            &transport,
            &temp_store(),
            &Config::default(),
            None,
            |_| std::future::ready(()),
            |address| seen.borrow_mut().push(address.to_owned()),
        )
        .await
        .unwrap();
        assert_eq!(*seen.borrow(), offered);
    }
}

/// A malformed entry URL ends sign-in before anything can show it or poll the device code.
#[tokio::test]
async fn sign_in_refuses_any_address_but_the_plain_device_page() {
    use telmoni::auth::device;

    for address in [
        "https://telmoni.example.com/device?code=BCDF-GHJK",
        "https://telmoni.example.com/team/device#code=BCDF-GHJK",
        "https://secret@example.com/device",
        "https://telmoni.example.com/dev\u{0007}ice",
        "https://telmoni.example.com/device/BCDF-GHJK",
    ] {
        let transport = MockTransport::new();
        let mut reply: serde_json::Value = serde_json::from_str(DEVICE).unwrap();
        reply["verification_uri"] = address.into();
        transport.push_answer(200, reply.to_string());
        let error = device::sign_in(
            &transport,
            ENDPOINT,
            |_| std::future::ready(()),
            |_| panic!("sign-in handed a malformed address to the prompt"),
        )
        .await
        .unwrap_err();

        let reason = format!("{error:#}");
        assert!(reason.contains("expected a plain /device address"));
        assert!(!reason.contains(address));
        assert_eq!(transport.requests.lock().unwrap().len(), 1);
    }
}

/// What a host answered reaches the terminal as one line, with nothing that
/// could disguise it, and never an echoed token.
#[test]
fn a_hosts_words_are_made_printable() {
    use telmoni::client::Person;
    use telmoni::commands::{status, workspaces};

    let answer = |body: &str| LaneAnswer {
        status: 502,
        content_type: None,
        body: body.to_owned(),
    };
    for (body, shown) in [
        (
            "<html>\r\n  <h1>Bad\u{1b}[2J Gateway</h1>\n</html>",
            "request failed (502) <html> <h1>Bad[2J Gateway</h1> </html>",
        ),
        (
            r#"{"error":"Too\nmany\u001b[31m \u202erequests"}"#,
            "Too many[31m requests",
        ),
        (
            "GET /cli/v1/me Authorization: Bearer tmc_echoed_token",
            "request failed (502)",
        ),
        (
            r#"{"error":"bad request: Authorization: Bearer tmc_echoed_token"}"#,
            "request failed (502)",
        ),
        (
            r#"{"type":"about:blank","title":"Bad","detail":"Bearer tmc_echoed_token"}"#,
            "request failed (502)",
        ),
    ] {
        assert_eq!(parse_lane_error(&answer(body)).message, shown);
    }

    let hostile = "Web\u{1b}[1A\u{202e}\u{7}";
    let person = Person {
        id: "p1".into(),
        email: None,
        name: None,
        display_name: Some(hostile.into()),
        expires_in: 5,
    };
    assert_eq!(person.label(), "Web[1A");
    let json = status::render(true, &person, ENDPOINT, None);
    assert!(json.contains(r#""displayName": "Web[1A""#), "{json}");
    let workspace = Some("Lab\u{1b}[1A\u{202e}\u{7}");
    let json = status::render(true, &person, ENDPOINT, workspace);
    assert!(json.contains(r#""workspace": "Lab[1A""#), "{json}");
    let text = status::render(false, &person, ENDPOINT, workspace);
    assert!(
        text.lines().any(|line| line == "Workspace: Lab[1A"),
        "{text}"
    );
    // The joiners spell emoji and Persian words: they stay, as on the platform.
    for kept in ["👩\u{200d}💻 Team", "می\u{200c}خواهم", "مشروع", "José"] {
        assert_eq!(telmoni::transport::printable(kept), kept);
    }
    let listed: Vec<telmoni::client::Workspace> = serde_json::from_value(serde_json::json!([{
        "id": ACME, "name": hostile
    }]))
    .unwrap();
    assert_eq!(
        workspaces::render(&listed, None),
        format!("  {ACME}  Web[1A")
    );
}

/// A start the platform refuses, an interval of nothing and a 400 that is no
/// device-flow code each end or pace the sign-in rather than spin.
#[tokio::test]
async fn sign_in_survives_answers_out_of_the_ordinary() {
    use std::cell::RefCell;
    use telmoni::auth::device;

    let no_wait = |_| std::future::ready(());

    let transport = MockTransport::new();
    transport.push_answer(429, r#"{"error":"Too many sign-ins. Try again shortly."}"#);
    let err = device::sign_in(&transport, ENDPOINT, no_wait, |_| panic!("nothing to show"))
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "Too many sign-ins. Try again shortly.");

    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE.replace(r#""interval":5"#, r#""interval":0"#));
    transport.push_answer(400, PENDING);
    transport.push_answer(200, TOKEN);
    let slept = RefCell::new(Vec::new());
    device::sign_in(&transport, ENDPOINT, recording(&slept), |_| {})
        .await
        .unwrap();
    assert_eq!(*slept.borrow(), [1, 1]);

    let transport = MockTransport::new();
    transport.push_answer(200, DEVICE);
    transport.push_answer(400, r#"{"error":"A request the platform could not read."}"#);
    let err = device::sign_in(&transport, ENDPOINT, no_wait, |_| {})
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "A request the platform could not read.");
    assert_eq!(transport.requests.lock().unwrap().len(), 2);

    // A host that echoes the poll back never has the device code shown.
    for status in [400, 502] {
        let transport = MockTransport::new();
        transport.push_answer(
            200,
            DEVICE.replace(r#""expires_in":600"#, r#""expires_in":8"#),
        );
        transport.push_answer(status, r#"{"error":"bad body: dc_secret_device_code"}"#);
        let err = device::sign_in(&transport, ENDPOINT, no_wait, |_| {})
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains(&format!("request failed ({status})")), "{err}");
        assert!(!err.contains("dc_secret_device_code"), "{err}");
    }
}

/// The saved session's endpoint comes last: after the flag, the variable and
/// the configuration file.
#[test]
fn the_saved_endpoint_is_the_last_resort() {
    use telmoni::config::{Config, resolve_endpoint_or_saved};

    let saved = Some("https://saved.example");
    let file = Config {
        endpoint: Some("https://file.example".into()),
        ..Config::default()
    };
    let none = Config::default();
    for (flag, env, config, chosen) in [
        (
            Some("https://flag.example"),
            Some("https://env.example"),
            &file,
            "https://flag.example",
        ),
        (
            None,
            Some("https://env.example"),
            &file,
            "https://env.example",
        ),
        (None, None, &file, "https://file.example"),
        (None, None, &none, "https://saved.example"),
    ] {
        assert_eq!(
            resolve_endpoint_or_saved(flag, env, config, saved).unwrap(),
            chosen
        );
    }
}
