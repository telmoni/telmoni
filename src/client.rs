//! Requests to a Telmoni server's `/cli/v1` API for sign-in, account status, workspaces and logout.

use anyhow::Result;
use serde::Deserialize;

use crate::output::{REDACTED, printable};
use crate::transport::{LaneError, LaneRequest, Transport, expect_json, parse_lane_error};

/// A sign-in the CLI started, as `POST /cli/v1/device` answers it: the code
/// the person confirms in the browser, and the one the CLI polls with.
#[derive(Clone, Deserialize)]
pub struct DeviceStart {
    pub device_code: String,
    pub user_code: String,
    #[serde(deserialize_with = "verification_uri")]
    pub verification_uri: String,
    /// Seconds the codes stay good.
    pub expires_in: u64,
    /// Seconds to wait between polls.
    pub interval: u64,
}

/// Only the plain entry page can ask the person to type their code.
pub(crate) fn plain_device_page(address: &str) -> Option<reqwest::Url> {
    let page = reqwest::Url::parse(address).ok()?;
    (matches!(page.scheme(), "http" | "https")
        && page.username().is_empty()
        && page.password().is_none()
        && page.path().ends_with("/device")
        && page.query().is_none()
        && page.fragment().is_none())
    .then_some(page)
}

fn verification_uri<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let address = String::deserialize(input)?;
    plain_device_page(&address)
        .map(|page| page.to_string())
        .ok_or_else(|| serde::de::Error::custom("expected a plain /device address"))
}

/// ⚠ By hand: the device code turns into a session.
impl std::fmt::Debug for DeviceStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            device_code: _,
            user_code,
            verification_uri: _,
            expires_in,
            interval,
        } = self;
        f.debug_struct("DeviceStart")
            .field("device_code", &REDACTED)
            .field("user_code", user_code)
            .field("verification_uri", &REDACTED)
            .field("expires_in", expires_in)
            .field("interval", interval)
            .finish()
    }
}

/// A CLI session, which the platform hands over once.
#[derive(Clone, Deserialize)]
pub struct Token {
    pub access_token: String,
    /// Seconds until the session expires.
    pub expires_in: i64,
}

/// ⚠ By hand: the token signs in.
impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Token")
            .field("access_token", &REDACTED)
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

/// Where a sign-in stands, as the platform answers a poll.
#[derive(Debug)]
pub enum Poll {
    /// Confirmed: the session, handed over this once.
    SignedIn(Token),
    /// Not answered yet.
    Pending,
    /// Polled too soon: wait five seconds longer from now on.
    SlowDown,
    /// Refused in the browser.
    Denied,
    /// The code ran out, or the platform no longer knows it.
    Expired,
    /// No answer, a 5xx, a 408 or a 429: the platform may be redeploying, and
    /// the person may have confirmed already, so the poll is worth asking again.
    Unanswered(String),
}

/// Starts a sign-in via `POST {endpoint}/cli/v1/device`.
pub async fn start_sign_in(transport: &impl Transport, endpoint: &str) -> Result<DeviceStart> {
    let req = LaneRequest::to(reqwest::Method::POST, endpoint, "/cli/v1/device");
    expect_json(
        &transport.send(req).await?,
        200,
        "the /cli/v1/device answer",
    )
}

/// Asks whether the person answered, via `POST {endpoint}/cli/v1/token`.
pub async fn poll_sign_in(
    transport: &impl Transport,
    endpoint: &str,
    device_code: &str,
) -> Result<Poll> {
    let req = LaneRequest {
        body: Some(serde_json::json!({ "device_code": device_code }).to_string()),
        ..LaneRequest::to(reqwest::Method::POST, endpoint, "/cli/v1/token")
    };
    let answer = match transport.send(req).await {
        Ok(answer) => answer,
        Err(err) => return Ok(Poll::Unanswered(err.to_string())),
    };
    // ⚠ A host that echoes the poll back would put the device code in its words.
    let refusal = || parse_lane_error(&answer).withholding(device_code);
    // A proxy or limiter in front of the platform may say wait (429) or retry
    // (408) as well as a 5xx.
    if answer.status >= 500 || matches!(answer.status, 408 | 429) {
        return Ok(Poll::Unanswered(refusal().message));
    }
    if answer.status == 400 {
        let body = serde_json::from_str::<serde_json::Value>(&answer.body).ok();
        match body.as_ref().and_then(|body| body.get("error")?.as_str()) {
            Some("authorization_pending") => return Ok(Poll::Pending),
            Some("slow_down") => return Ok(Poll::SlowDown),
            Some("access_denied") => return Ok(Poll::Denied),
            // The platform forgets a code once it has expired.
            Some("expired_token" | "invalid_grant") => return Ok(Poll::Expired),
            _ => {}
        }
    }
    if answer.status != 200 {
        return Err(refusal().into());
    }
    expect_json(&answer, 200, "the /cli/v1/token answer").map(Poll::SignedIn)
}

/// The signed-in person, as `GET /cli/v1/me` answers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Person {
    /// Person identifier, a UUID.
    pub id: String,
    pub email: Option<String>,
    /// The name their sign-in provider gives.
    pub name: Option<String>,
    /// The name they chose in the console, ahead of the provider's.
    pub display_name: Option<String>,
    /// Seconds left on the session.
    pub expires_in: i64,
}

impl Person {
    /// How the CLI names them, as the console does: the name they chose,
    /// else their provider's, with their address; printable.
    #[must_use]
    pub fn label(&self) -> String {
        let given = |name: Option<&str>| {
            name.map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        };
        let name = given(self.display_name.as_deref()).or_else(|| given(self.name.as_deref()));
        printable(&match (name, self.email.as_deref()) {
            (Some(name), Some(email)) => format!("{name} ({email})"),
            (Some(name), None) => name,
            (None, Some(email)) => email.to_owned(),
            (None, None) => self.id.clone(),
        })
    }
}

/// Who the session `token` belongs to, via `GET {endpoint}/cli/v1/me`.
pub async fn me(transport: &impl Transport, endpoint: &str, token: &str) -> Result<Person> {
    read(
        transport,
        endpoint,
        ("/cli/v1/me", "the /cli/v1/me answer"),
        token,
    )
    .await
}

/// What `GET {endpoint}{path}` answers the session `token`, decoded; `what`
/// names the answer in an error.
async fn read<T: serde::de::DeserializeOwned>(
    transport: &impl Transport,
    endpoint: &str,
    (path, what): (&str, &'static str),
    token: &str,
) -> Result<T> {
    let req = LaneRequest::signed(reqwest::Method::GET, endpoint, path, token);
    expect_json(&transport.send(req).await?, 200, what)
}

/// Ends the session `token` via `POST {endpoint}/cli/v1/logout`.
pub async fn sign_out(transport: &impl Transport, endpoint: &str, token: &str) -> Result<()> {
    let req = LaneRequest::signed(reqwest::Method::POST, endpoint, "/cli/v1/logout", token);
    let answer = transport.send(req).await?;
    if (200..300).contains(&answer.status) {
        Ok(())
    } else {
        Err(parse_lane_error(&answer).into())
    }
}

/// Whether `err` is the platform refusing the session: it expired, or was
/// signed out.
#[must_use]
pub fn session_refused(err: &anyhow::Error) -> bool {
    err.downcast_ref::<LaneError>()
        .is_some_and(|refusal| refusal.status == 401)
}

/// A workspace the signed-in person belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Workspace {
    /// Workspace identifier, a UUID.
    pub id: String,
    pub name: String,
}

/// The workspaces the session's person belongs to, via
/// `GET {endpoint}/cli/v1/workspaces`.
pub async fn workspaces(
    transport: &impl Transport,
    endpoint: &str,
    token: &str,
) -> Result<Vec<Workspace>> {
    #[derive(Deserialize)]
    struct Workspaces {
        workspaces: Vec<Workspace>,
    }
    let answer: Workspaces = read(
        transport,
        endpoint,
        ("/cli/v1/workspaces", "the /cli/v1/workspaces answer"),
        token,
    )
    .await?;
    Ok(answer.workspaces)
}

/// Bounds the agent IDs accepted from a registry or at the terminal.
pub(crate) const SLUG_MAX: usize = 48;

/// Agent IDs must also be safe as single directory names.
#[must_use]
pub(crate) fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= SLUG_MAX
        && s.split('-').all(|run| {
            !run.is_empty()
                && run
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}
