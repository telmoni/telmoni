//! HTTP transport and error handling for requests to the user's Telmoni
//! server, and the downloads `agent registry` and `agent install` make.

use hyper_rustls::ConfigBuilderExt as _;
use std::future::Future;
use std::time::Duration;

use anyhow::Context;
use tracing::debug;

/// What `Debug` shows in place of a secret.
pub(crate) const REDACTED: &str = "<redacted>";

/// The longest a request may take, from connecting to the last byte of the
/// answer: without one a stalled connection waits forever. Well past what a
/// healthy platform takes to answer any lane the CLI calls, so a problem the
/// server answers arrives first and only a stalled host runs this out.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The longest connecting may take, within `REQUEST_TIMEOUT`: a host that
/// never answers fails in seconds rather than at the end of the whole budget.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Request sent to a Telmoni lane.
#[derive(Clone)]
pub struct LaneRequest {
    /// HTTP method.
    pub method: reqwest::Method,
    /// Absolute URL.
    pub url: String,
    /// The session's token, for `Authorization: Bearer <token>`.
    pub bearer: Option<String>,
    /// A JSON body, sent as `application/json`.
    pub body: Option<String>,
}

impl LaneRequest {
    /// `method` on `path` under `endpoint`, with nothing else set.
    pub fn to(method: reqwest::Method, endpoint: &str, path: &str) -> Self {
        Self {
            method,
            url: format!("{}{path}", endpoint.trim_end_matches('/')),
            bearer: None,
            body: None,
        }
    }

    /// As [`Self::to`], carrying the session's `token`.
    #[must_use]
    pub fn signed(method: reqwest::Method, endpoint: &str, path: &str, token: &str) -> Self {
        Self {
            bearer: Some(token.to_owned()),
            ..Self::to(method, endpoint, path)
        }
    }
}

/// ⚠ By hand: the bearer is the session's token.
impl std::fmt::Debug for LaneRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Destructured, so a field added later has to be placed here: shown,
        // or redacted.
        let Self {
            method,
            url,
            bearer,
            body,
        } = self;
        // A sign-in's poll carries its device code in the body.
        f.debug_struct("LaneRequest")
            .field("method", method)
            .field("url", &loggable_url(url))
            .field("bearer", &bearer.as_ref().map(|_| REDACTED))
            .field("body", &body.as_ref().map(|_| REDACTED))
            .finish()
    }
}

/// Raw response from a Telmoni lane.
#[derive(Clone)]
pub struct LaneAnswer {
    /// HTTP status code.
    pub status: u16,
    /// Response Content-Type header value.
    pub content_type: Option<String>,
    /// Raw body string.
    pub body: String,
}

/// ⚠ By hand: a host that echoes a request back would put the token in the body.
impl std::fmt::Debug for LaneAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self {
            status,
            content_type,
            body: _,
        } = self;
        f.debug_struct("LaneAnswer")
            .field("status", status)
            .field("content_type", content_type)
            .field("body", &REDACTED)
            .finish()
    }
}

/// Abstract transport trait allowing deterministic unit testing without a network server.
pub trait Transport {
    /// Sends a lane request and returns the lane answer.
    fn send(&self, req: LaneRequest) -> impl Future<Output = anyhow::Result<LaneAnswer>>;
}

/// Constructs the standardized User-Agent string:
/// `telmoni-cli/<version> (<os>; <arch>)`
pub fn build_user_agent() -> String {
    format!(
        "telmoni-cli/{} ({}; {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// Standard error representation returned by Telmoni API lanes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneError {
    /// HTTP status code.
    pub status: u16,
    /// The one-line message to show.
    pub message: String,
}

impl std::fmt::Display for LaneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for LaneError {}

/// `text` without what could disguise it on a terminal: control characters,
/// U+2028, U+2029 and the platform's hidden set (`name::hidden`), joiners kept.
/// ⚠ Every string a host answered passes through here before it is shown.
#[must_use]
pub fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c,
                    '\u{061c}'
                    | '\u{200b}'
                    | '\u{200e}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{2064}'
                    | '\u{2066}'..='\u{206f}'
                    | '\u{feff}'
                    | '\u{fff9}'..='\u{fffb}'
                    | '\u{e0000}'..='\u{e007f}')
        })
        .collect()
}

/// An error and its causes, as [`printable`] shows them.
pub(crate) fn printable_error(why: &anyhow::Error) -> String {
    printable(&format!("{why:#}"))
}

/// `text` on one printable line: a proxy's error page has many.
pub(crate) fn one_line(text: &str) -> String {
    printable(&text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// At most 60 characters of `line`, as a list shows it, with `…` where more
/// was left out.
pub(crate) fn clipped(line: &str) -> String {
    let mut shown: String = line.chars().take(60).collect();
    if line.chars().nth(60).is_some() {
        shown.push('…');
    }
    shown
}

/// What starts every CLI session's token, as the platform names it.
const CLI_TOKEN: &str = "tmc_";

/// Recognize Telmoni credentials even in a quoted URL or diagnostic.
pub(crate) fn has_token(text: &str) -> bool {
    text.contains(CLI_TOKEN)
        || text
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|word| word.starts_with("tm_"))
}

/// A refusal told by its status alone.
fn failed(status: u16) -> String {
    format!("request failed ({status})")
}

impl LaneError {
    /// The refusal, told by its status alone where its words quote `secret`.
    pub(crate) fn withholding(mut self, secret: &str) -> Self {
        if !secret.is_empty() && self.message.contains(secret) {
            self.message = failed(self.status);
        }
        self
    }
}

/// Parses non-2xx lane answers into a structured `LaneError`, its message
/// one printable line.
pub fn parse_lane_error(answer: &LaneAnswer) -> LaneError {
    let mut err = serde_json::from_str::<serde_json::Value>(&answer.body)
        .ok()
        .and_then(|val| {
            parse_problem_json(&val, answer.status)
                .or_else(|| parse_simple_error_json(&val, answer.status))
        })
        .unwrap_or_else(|| parse_fallback_body(&answer.body, answer.status))
        // ⚠ A host that echoes a request back would put the token in its words.
        .withholding(CLI_TOKEN);
    err.message = one_line(&err.message);
    err
}

/// The body as `T` when the answer has `status`; any other answer is the
/// `LaneError` it carries, so every caller reads a refusal the same way.
pub fn expect_json<T: serde::de::DeserializeOwned>(
    answer: &LaneAnswer,
    status: u16,
    what: &'static str,
) -> anyhow::Result<T> {
    if answer.status != status {
        return Err(parse_lane_error(answer).into());
    }
    serde_json::from_str(&answer.body).with_context(|| format!("decoding {what}"))
}

/// Shape 1: `application/problem+json`: `{ "type": string, "title": string, "detail"?: string }`
fn parse_problem_json(val: &serde_json::Value, status: u16) -> Option<LaneError> {
    val.get("type").and_then(|v| v.as_str())?;
    let title = val.get("title").and_then(|v| v.as_str())?;

    let detail = val.get("detail").and_then(|v| v.as_str());
    let message = match detail {
        Some(d) if !d.trim().is_empty() => format!("{title}: {d}"),
        _ => title.to_string(),
    };

    Some(LaneError { status, message })
}

/// Shape 2: `{ "error": string }`
fn parse_simple_error_json(val: &serde_json::Value, status: u16) -> Option<LaneError> {
    let err_msg = val.get("error").and_then(|v| v.as_str())?;
    Some(LaneError {
        status,
        message: err_msg.to_string(),
    })
}

/// Shape 3: Text snippet fallback for unstructured responses.
fn parse_fallback_body(body: &str, status: u16) -> LaneError {
    let snippet: String = body.chars().take(200).collect();
    let message = if snippet.trim().is_empty() {
        failed(status)
    } else {
        format!("{} {snippet}", failed(status))
    };

    LaneError { status, message }
}

/// Credentials can occur in userinfo, the path, or a query. Only the host
/// and redacted path of a parsed address belong in diagnostics.
pub fn loggable_url(url: &str) -> String {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return "<invalid URL>".to_owned();
    };
    let mut shown = format!("{}://", parsed.scheme());
    let host = parsed.host_str().unwrap_or_default();
    shown.push_str(if has_token(host) { "…" } else { host });
    if let Some(port) = parsed.port() {
        shown.push(':');
        shown.push_str(&port.to_string());
    }
    // The parser gives a bare host the path `/`; one the address never had
    // is not shown.
    if parsed.path() != "/" || url.ends_with('/') {
        shown.push_str(&loggable_path(parsed.path()));
    }
    shown
}

/// `path` with every segment carrying a token's or an API key's prefix
/// anywhere in it cut out: what a shell wraps one in rides with it.
fn loggable_path(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            if segment.contains("tm_") || segment.contains(CLI_TOKEN) {
                "…"
            } else {
                segment
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// Whether `host`, as `Url::host_str` spells it, is this machine: `localhost`
/// or a loopback address, as the platform reads it. A name under `.localhost`
/// is not: not every resolver keeps one here. An IPv6 address comes in brackets.
pub(crate) fn is_loopback_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<std::net::IpAddr>() {
        Ok(address) => address.is_loopback(),
        Err(_) => host == "localhost",
    }
}

/// ⚠ Plain HTTP reaches only this machine: a request can carry the session.
pub fn refuse_cleartext(url: &str) -> anyhow::Result<()> {
    if let Ok(parsed) = reqwest::Url::parse(url)
        && parsed.scheme() == "http"
    {
        let host = parsed.host_str().unwrap_or_default();
        if !is_loopback_host(host) {
            let host = if has_token(host) { "…" } else { host };
            anyhow::bail!(
                "refusing to send credentials over unencrypted HTTP to '{host}'; use HTTPS"
            );
        }
    }
    Ok(())
}

/// ⚠ Whether `url` goes straight to this machine, past any proxy the
/// environment names. reqwest exempts no loopback host from the system's
/// proxy variables, so a proxy would take a plain-HTTP request to this
/// machine, bearer and all, off it in the clear: the one thing
/// `refuse_cleartext` allows plain HTTP for. A remote proxy cannot reach this
/// machine's ports anyway.
pub fn bypasses_proxy(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|parsed| parsed.host_str().is_some_and(is_loopback_host))
}

/// Production implementation of `Transport` backed by `reqwest`.
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    /// Every other host, through any proxy the environment names.
    client: reqwest::Client,
    /// This machine, through none (`bypasses_proxy`).
    direct: reqwest::Client,
}

impl ReqwestTransport {
    /// Creates a new `ReqwestTransport` with the standardized user agent.
    pub fn new() -> anyhow::Result<Self> {
        let build =
            |builder: reqwest::ClientBuilder| builder.build().context("building the HTTP client");
        let client = build(client_builder())?;
        let direct = build(client_builder().no_proxy())?;
        Ok(Self { client, direct })
    }

    fn client_for(&self, url: &str) -> &reqwest::Client {
        if bypasses_proxy(url) {
            &self.direct
        } else {
            &self.client
        }
    }
}

/// One builder for both clients, so they cannot drift apart on anything but
/// the proxy.
fn client_builder() -> reqwest::ClientBuilder {
    let mut tls = rustls::ClientConfig::builder()
        .with_webpki_roots()
        .with_no_client_auth();
    tls.alpn_protocols.push(b"http/1.1".to_vec());
    reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .user_agent(build_user_agent())
        // Platform lanes never redirect. Downloads validate each new destination.
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
}

/// The longest a download for `agent install` may take: a build is large.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// Reads the registry into memory within its smaller byte limit.
pub async fn download(url: &str, most: usize) -> anyhow::Result<Vec<u8>> {
    let mut body = Vec::new();
    download_into(url, most, &mut body).await?;
    Ok(body)
}

/// Use the same address policy when listing builds and when following their redirects.
pub(crate) fn check_download_url(url: &reqwest::Url) -> anyhow::Result<()> {
    if !url.username().is_empty() || url.password().is_some() {
        anyhow::bail!("refusing credentials in a download address");
    }
    if !(url.scheme() == "https"
        || url.scheme() == "http" && url.host_str().is_some_and(is_loopback_host))
    {
        anyhow::bail!("downloads require HTTPS or loopback HTTP");
    }
    Ok(())
}

/// ⚠ An address elsewhere cannot send a download, or name a build, on this
/// machine, where a service the person runs could answer it.
pub(crate) fn check_reached_from(origin: &reqwest::Url, url: &reqwest::Url) -> anyhow::Result<()> {
    check_download_url(url)?;
    let local = |url: &reqwest::Url| url.host_str().is_some_and(is_loopback_host);
    if local(url) && !local(origin) {
        anyhow::bail!("refusing a download address on this machine named from elsewhere");
    }
    Ok(())
}

/// Recheck the URL and its proxy on each hop, sharing one deadline across the download.
pub(crate) async fn download_into(
    url: &str,
    most: usize,
    output: &mut impl std::io::Write,
) -> anyhow::Result<()> {
    let clients = ReqwestTransport::new()?;
    let origin = reqwest::Url::parse(url).context("reading a download's address")?;
    let mut url = origin.clone();
    let deadline = std::time::Instant::now() + DOWNLOAD_TIMEOUT;
    let mut redirects = 0;
    loop {
        check_reached_from(&origin, &url)?;
        let shown = loggable_url(url.as_str());
        let remaining = deadline
            .checked_duration_since(std::time::Instant::now())
            .with_context(|| format!("timed out waiting for {shown}"))?;
        debug!(url = %shown, "download");
        let mut answer = clients
            .client_for(url.as_str())
            .get(url.clone())
            .timeout(remaining)
            .send()
            .await
            .map_err(|err| request_failed(url.as_str(), &err))?;
        if matches!(answer.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
            anyhow::ensure!(
                redirects < 10,
                "too many redirects downloading from {shown}"
            );
            let location = answer
                .headers()
                .get(reqwest::header::LOCATION)
                .context("download redirect missing its location")?
                .to_str()
                .context("invalid download redirect location")?;
            url = url
                .join(location)
                .context("invalid download redirect location")?;
            redirects += 1;
            continue;
        }
        anyhow::ensure!(
            answer.status().is_success(),
            "{shown} answered {}",
            answer.status()
        );
        let mut left = most;
        while let Some(chunk) = answer
            .chunk()
            .await
            .map_err(|err| request_failed(url.as_str(), &err))?
        {
            left = left
                .checked_sub(chunk.len())
                .with_context(|| format!("{shown} sent more than {most} bytes"))?;
            output.write_all(&chunk).context("writing the download")?;
        }
        return Ok(());
    }
}

/// The one line `main` prints for a request that got no answer. The cause at
/// the bottom of the chain is what tells a refused connection, a name that
/// does not resolve and a certificate that does not verify apart.
fn request_failed(url: &str, err: &reqwest::Error) -> anyhow::Error {
    let url = loggable_url(url);
    if err.is_timeout() {
        return anyhow::anyhow!("timed out waiting for {url}");
    }
    let mut cause: &dyn std::error::Error = err;
    while let Some(source) = cause.source() {
        cause = source;
    }
    anyhow::anyhow!("request to {url} failed: {cause}")
}

/// A received 401 is authoritative even when reading its explanation fails.
fn response_body<E>(status: u16, body: Result<String, E>) -> Result<String, E> {
    match body {
        Err(_) if status == 401 => Ok(String::new()),
        other => other,
    }
}

impl Transport for ReqwestTransport {
    async fn send(&self, req: LaneRequest) -> anyhow::Result<LaneAnswer> {
        refuse_cleartext(&req.url)?;
        debug!(
            method = %req.method,
            url = %loggable_url(&req.url),
            "request"
        );

        let mut builder = self.client_for(&req.url).request(req.method, &req.url);
        if let Some(token) = req.bearer {
            // Marked sensitive, so no `Debug` of the request shows it.
            builder = builder.bearer_auth(token);
        }
        if let Some(body) = req.body {
            builder = builder
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body);
        }

        let resp = builder
            .send()
            .await
            .map_err(|err| request_failed(&req.url, &err))?;

        let status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = response_body(status, resp.text().await)
            .map_err(|err| request_failed(&req.url, &err))?;
        debug!(status, content_type = content_type.as_deref(), "answer");

        Ok(LaneAnswer {
            status,
            content_type,
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::ErrorKind;

    /// Follow redirects without forwarding request metadata and stop at the byte or hop limit.
    #[tokio::test]
    async fn download_limits_apply_through_redirects() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        for (redirects, location, most, failure) in [
            (10, "/next", 4, None),
            (11, "/next", 4, Some("too many redirects")),
            (1, "http://remote.invalid/file", 4, Some("require HTTPS")),
            (
                1,
                "http://user@localhost/file",
                4,
                Some("refusing credentials"),
            ),
            (0, "", 3, Some("sent more than 3 bytes")),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!(
                "http://{}/start?ticket=test",
                listener.local_addr().unwrap()
            );
            let server = async {
                let requests = redirects + usize::from(failure.is_none() || redirects == 0);
                for hop in 0..requests {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let mut headers = Vec::new();
                    while !headers.ends_with(b"\r\n\r\n") {
                        headers.push(stream.read_u8().await.unwrap());
                    }
                    let headers = String::from_utf8(headers).unwrap().to_ascii_lowercase();
                    assert!(!headers.contains("referer:") && !headers.contains("authorization:"));
                    let response = if hop < redirects {
                        format!(
                            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nConnection: close\r\n\r\n"
                        )
                    } else {
                        "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\ndone".to_owned()
                    };
                    stream.write_all(response.as_bytes()).await.unwrap();
                }
            };
            let ((), result) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(server, download(&url, most))
            })
            .await
            .unwrap();
            if let Some(message) = failure {
                assert!(result.unwrap_err().to_string().contains(message));
            } else {
                assert_eq!(result.unwrap(), b"done");
            }
        }
    }

    /// Only an address on this machine can lead a download back to it.
    #[test]
    fn a_remote_address_cannot_lead_to_this_machine() {
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        let remote = url("https://cdn.example.com/registry.json");
        let local = url("http://127.0.0.1:8080/registry.json");
        for (origin, next, allowed) in [
            (&remote, "https://objects.example.com/build.tar.gz", true),
            (&remote, "http://127.0.0.1:9000/build.tar.gz", false),
            (&remote, "https://localhost/build.tar.gz", false),
            (&remote, "https://[::1]/build.tar.gz", false),
            (&local, "http://localhost:9000/build.tar.gz", true),
            (&local, "https://objects.example.com/build.tar.gz", true),
        ] {
            let checked = check_reached_from(origin, &url(next));
            assert_eq!(checked.is_ok(), allowed, "{origin} -> {next}");
        }
    }

    /// A cut-short 401 still classifies as an ended session, while other statuses keep the read error.
    #[test]
    fn a_truncated_refusal_still_ends_the_session() {
        let cut_short = || Err(ErrorKind::UnexpectedEof);
        let answer = LaneAnswer {
            status: 401,
            content_type: None,
            body: response_body(401, cut_short()).unwrap(),
        };
        let failure = expect_json::<serde_json::Value>(&answer, 200, "session").unwrap_err();
        assert!(crate::client::session_refused(&failure));
        for status in [200, 503] {
            assert_eq!(
                response_body(status, cut_short()),
                Err(ErrorKind::UnexpectedEof)
            );
        }
        assert_eq!(
            response_body(401, Ok::<_, ErrorKind>("reason".into())),
            Ok("reason".into())
        );
    }
}
