//! The server's public API, `/v1`: one request at a time, only to the server
//! it was made for.

use std::{collections::HashSet, fmt, time::Duration};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use telmoni::text::printable;
use ureq::{
    Agent, Body, Proxy,
    http::Response,
    tls::{RootCerts, TlsConfig},
};
use uuid::Uuid;

use super::origin::Origin;

#[derive(Debug)]
pub enum Error {
    /// No session, or one that has ended.
    SignedOut(String),
    /// The server said no, by its code.
    Refused {
        code: String,
        message: String,
    },
    /// No answer, or one that does not say whether the request was done.
    Unclear(String),
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SignedOut(message)
            | Self::Refused { message, .. }
            | Self::Unclear(message)
            | Self::Other(message) => f.write_str(&printable(message)),
        }
    }
}

#[derive(Deserialize)]
pub struct Device {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

pub enum Poll {
    SignedIn(String),
    Pending,
    SlowDown,
    NoResponse,
}

#[derive(Deserialize)]
pub struct Me {
    pub id: Uuid,
    pub email: Option<String>,
    pub name: Option<String>,
    pub display_name: Option<String>,
}

#[derive(Clone, Deserialize)]
pub struct Workspace {
    pub id: Uuid,
    pub name: String,
    pub default: bool,
}

#[derive(Deserialize)]
struct Workspaces {
    workspaces: Vec<Workspace>,
    next: Option<Uuid>,
}

#[derive(Deserialize)]
struct Key {
    id: Uuid,
}

#[derive(Deserialize)]
struct Keys {
    items: Vec<Key>,
    next: Option<Uuid>,
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
    #[serde(default)]
    code: String,
}

pub struct Client {
    agent: Agent,
    origin: Origin,
    token: Option<String>,
}

/// The console names this computer from it. ⚠ `telmoni-cli` is the name the
/// server knows this program by, not the package's.
fn user_agent() -> String {
    format!(
        "telmoni-cli/{} ({}; {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

impl Client {
    pub fn new(origin: Origin, token: Option<String>) -> Self {
        let local = origin.is_loopback_http();
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .https_only(!local)
            // A redirect would hand the bearer to wherever it points.
            .max_redirects(0)
            // A proxy would carry plain HTTP off this computer.
            .proxy(if local { None } else { Proxy::try_from_env() })
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(user_agent())
            .build()
            .new_agent();
        Self {
            agent,
            origin,
            token,
        }
    }

    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    fn send(&self, method: &str, path: &str, body: Option<&str>) -> Result<Answer, Error> {
        let uri = format!("{}{path}", self.origin);
        let bearer = self.token.as_ref().map(|token| format!("Bearer {token}"));
        let sent = if method == "POST" {
            let mut request = self.agent.post(&uri);
            if let Some(bearer) = &bearer {
                request = request.header("authorization", bearer);
            }
            match body {
                Some(body) => request
                    .header("content-type", "application/json")
                    .send(body),
                None => request.send_empty(),
            }
        } else {
            let mut request = match method {
                "DELETE" => self.agent.delete(&uri),
                _ => self.agent.get(&uri),
            };
            if let Some(bearer) = &bearer {
                request = request.header("authorization", bearer);
            }
            request.call()
        };
        sent.and_then(Answer::read)
            .map_err(|error| Error::Unclear(format!("could not reach {}: {error}", self.origin)))
    }

    fn unexpected_answer(&self) -> Error {
        Error::Unclear(format!(
            "{} gave an answer this version of telmoni cannot read",
            self.origin
        ))
    }

    fn delete(&self, path: &str) -> Result<(), Error> {
        let answer = self.send("DELETE", path, None)?;
        match answer.status {
            204 => Ok(()),
            _ => Err(self.refusal(path, &answer)),
        }
    }

    fn json<T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> Result<T, Error> {
        let answer = self.send(method, path, body)?;
        match answer.status {
            200 => answer.json().ok_or_else(|| self.unexpected_answer()),
            _ => Err(self.refusal(path, &answer)),
        }
    }

    fn refusal(&self, path: &str, answer: &Answer) -> Error {
        let origin = &self.origin;
        // A token or session diagnostic could quote the credentials we sent.
        // A 401 only needs its shape checked and never displays the message.
        let body: Option<ErrorBody> = answer.json().filter(|_| {
            answer.status == 401 || !matches!(path, "/v1/auth/token" | "/v1/auth/session")
        });
        match (answer.status, body) {
            (200..=299, _) => self.unexpected_answer(),
            (300..=399, _) => Error::Other(format!(
                "{origin} sends requests elsewhere: sign in at the server's own address"
            )),
            (401, Some(_)) => Error::SignedOut(format!(
                "your session on {origin} has ended: run `telmoni login {origin}`"
            )),
            (500..=599, body) => Error::Unclear(match body {
                Some(body) => body.error,
                None => format!("{origin} answered {}", answer.status),
            }),
            (_, Some(body)) => Error::Refused {
                code: body.code,
                message: body.error,
            },
            (status, None) => Error::Other(format!(
                "{origin} answered {status}: is it a Telmoni server, and up to date?"
            )),
        }
    }

    /// The page to approve this sign-in on, in this computer's browser.
    pub fn start_browser_sign_in(
        &self,
        port: u16,
        code_challenge: &str,
        state: &str,
    ) -> Result<String, Error> {
        #[derive(Deserialize)]
        struct Started {
            authorization_uri: String,
        }
        let body = json!({ "port": port, "code_challenge": code_challenge, "state": state });
        let started: Started =
            self.json("POST", "/v1/auth/browser-sign-ins", Some(&body.to_string()))?;
        let uri = started.authorization_uri;
        // It is handed to a program that opens whatever it is given.
        let web = uri.split_once("://").is_some_and(|(scheme, rest)| {
            let Some((host, _)) = rest.split_once('/') else {
                return false;
            };
            (scheme == "https" || (scheme == "http" && self.origin.is_loopback_http()))
                && format!("{scheme}://{host}").parse::<Origin>().is_ok()
        });
        if web
            && uri
                .bytes()
                .all(|b| b.is_ascii_graphic() && !b"\"'`<>\\^{|}".contains(&b))
        {
            Ok(uri)
        } else {
            Err(self.unexpected_answer())
        }
    }

    /// Trades the code the browser brought for a session. It works once.
    pub fn redeem(&self, code: &str, code_verifier: &str) -> Result<String, Error> {
        let body = json!({ "code": code, "code_verifier": code_verifier }).to_string();
        let answer = self.send("POST", "/v1/auth/token", Some(&body))?;
        match answer.status {
            200 => session_token(&answer),
            400 => Err(Error::Other(
                "the server did not accept the sign-in. To try again, repeat the same login command.".into(),
            )),
            _ => Err(self.refusal("/v1/auth/token", &answer)),
        }
    }

    pub fn start_sign_in(&self) -> Result<Device, Error> {
        self.json("POST", "/v1/auth/device-codes", None)
    }

    pub fn poll_sign_in(&self, device_code: &str) -> Result<Poll, Error> {
        let body = json!({ "device_code": device_code }).to_string();
        let answer = match self.send("POST", "/v1/auth/token", Some(&body)) {
            Err(Error::Unclear(_)) => return Ok(Poll::NoResponse),
            result => result?,
        };
        if answer.status == 400
            && let Some(body) = answer.json::<ErrorBody>()
        {
            return match body.error.as_str() {
                "authorization_pending" => Ok(Poll::Pending),
                "slow_down" => Ok(Poll::SlowDown),
                "access_denied" => Err(Error::Other("the sign-in was denied".into())),
                "expired_token" => Err(Error::Other(
                    "the code has expired. To try again, repeat the same login command.".into(),
                )),
                "invalid_grant" => Err(Error::Other(
                    "the device code is invalid or already used. To try again, repeat the same login command.".into(),
                )),
                _ => Err(Error::Other(
                    "the server did not accept the sign-in request".into(),
                )),
            };
        }
        if answer.status != 200 {
            return Err(self.refusal("/v1/auth/token", &answer));
        }
        session_token(&answer).map(Poll::SignedIn)
    }

    pub fn me(&self) -> Result<Me, Error> {
        self.json("GET", "/v1/auth/session", None)
    }

    pub fn end_session(&self) -> Result<(), Error> {
        self.delete("/v1/auth/session")
    }

    /// A membership can disappear between pages. A rejoined workspace
    /// can also show up a second time under a fresh membership.
    pub fn workspaces(&self) -> Result<Vec<Workspace>, Error> {
        for _ in 0..3 {
            let mut found = Vec::new();
            let mut ids = HashSet::new();
            let mut cursors = HashSet::new();
            let mut path = "/v1/workspaces".to_owned();
            loop {
                let page = match self.json::<Workspaces>("GET", &path, None) {
                    Err(Error::Refused { code, .. }) if code == "feed_changed" => break,
                    answer => answer?,
                };
                if page
                    .next
                    .is_some_and(|next| page.workspaces.is_empty() || !cursors.insert(next))
                {
                    return Err(Error::Other(
                        "the server returned an invalid workspace cursor".into(),
                    ));
                }
                if page
                    .workspaces
                    .iter()
                    .any(|workspace| !ids.insert(workspace.id))
                {
                    break;
                }
                found.extend(page.workspaces);
                let Some(next) = page.next else {
                    return Ok(found);
                };
                path = format!("/v1/workspaces?after={next}");
            }
        }
        Err(Error::Other(
            "your workspace list keeps changing: try again".into(),
        ))
    }

    /// Asked again after an unclear answer: the request's ID makes the second
    /// return what the first created.
    pub fn create_workspace(&self, name: &str) -> Result<Workspace, Error> {
        #[derive(Serialize)]
        struct New<'a> {
            request: Uuid,
            name: &'a str,
        }
        let request = Uuid::now_v7();
        let body = json!(New { request, name }).to_string();
        match self.json("POST", "/v1/workspaces", Some(&body)) {
            Err(Error::Unclear(_)) => self.json("POST", "/v1/workspaces", Some(&body)),
            answer => answer,
        }
    }

    pub fn delete_workspace(&self, workspace: Uuid) -> Result<(), Error> {
        self.delete(&format!("/v1/workspaces/{workspace}"))
    }

    pub fn keys(&self, workspace: Uuid) -> Result<Vec<Uuid>, Error> {
        let all = format!("/v1/workspaces/{workspace}/api-keys");
        let mut found = Vec::new();
        let mut path = all.clone();
        loop {
            let page: Keys = self.json("GET", &path, None)?;
            for key in &page.items {
                if found.last().is_some_and(|last| key.id <= *last) {
                    return Err(Error::Other(
                        "the server returned API keys out of order".into(),
                    ));
                }
                found.push(key.id);
            }
            let Some(next) = page.next else {
                return Ok(found);
            };
            if found.last() != Some(&next) || page.items.is_empty() {
                return Err(Error::Other(
                    "the server returned an invalid API key cursor".into(),
                ));
            }
            path = format!("{all}?after={next}");
        }
    }

    /// The new key's secret, which the server says once.
    pub fn issue_key(&self, workspace: Uuid, id: Uuid) -> Result<String, Error> {
        #[derive(Deserialize)]
        struct Issued {
            id: Uuid,
            secret: String,
        }
        let path = format!("/v1/workspaces/{workspace}/api-keys");
        let body = json!({ "id": id }).to_string();
        let issued: Issued = self.json("POST", &path, Some(&body))?;
        if issued.id != id || !valid_secret(&issued.secret, "tmp_") {
            return Err(self.unexpected_answer());
        }
        Ok(issued.secret)
    }

    pub fn revoke_key(&self, workspace: Uuid, id: Uuid) -> Result<(), Error> {
        let path = format!("/v1/workspaces/{workspace}/api-keys/{id}");
        if self.json::<bool>("DELETE", &path, None)? {
            Ok(())
        } else {
            Err(self.unexpected_answer())
        }
    }
}

/// The session a sign-in ends with.
fn session_token(answer: &Answer) -> Result<String, Error> {
    #[derive(Deserialize)]
    struct Token {
        access_token: String,
        token_type: String,
    }
    match answer.json::<Token>() {
        Some(token)
            if token.token_type == "Bearer" && valid_secret(&token.access_token, "tmc_") =>
        {
            Ok(token.access_token)
        }
        _ => Err(Error::Other(
            "the server did not return a valid device session".into(),
        )),
    }
}

/// Only print or keep a token of the kind this endpoint issues.
fn valid_secret(secret: &str, prefix: &str) -> bool {
    secret.strip_prefix(prefix).is_some_and(|value| {
        value.len() == 43
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })
}

struct Answer {
    status: u16,
    body: Vec<u8>,
}

impl Answer {
    fn read(mut response: Response<Body>) -> Result<Self, ureq::Error> {
        const LIMIT: u64 = 1024 * 1024;
        Ok(Self {
            status: response.status().as_u16(),
            body: response
                .body_mut()
                .with_config()
                .limit(LIMIT)
                .read_to_vec()?,
        })
    }

    /// `None` for a body of another shape, never quoted: it may hold a secret.
    fn json<T: DeserializeOwned>(&self) -> Option<T> {
        serde_json::from_slice(&self.body).ok()
    }
}
