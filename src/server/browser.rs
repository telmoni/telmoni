//! Signing in through the browser on this computer (RFC 8252): the server sends
//! it back to a port only this computer reaches, with a code that is good once
//! and only with the verifier kept here (PKCE, RFC 7636).

use std::{
    env,
    io::{self, BufRead as _, BufReader, Read as _, Write as _},
    net::{Ipv4Addr, TcpListener, TcpStream},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use aws_lc_rs::{digest, rand};

use super::api::Error;

/// How long a person has to sign in and approve, as long as a device code lasts.
const PATIENCE: Duration = Duration::from_secs(600);

/// Whether a browser opened from here could reach a port opened here: not over
/// SSH, nor without a desktop.
pub fn is_here() -> bool {
    let set = |name| env::var_os(name).is_some_and(|value| !value.is_empty());
    let desktop =
        cfg!(any(windows, target_os = "macos")) || set("DISPLAY") || set("WAYLAND_DISPLAY");
    desktop && !set("SSH_CONNECTION") && !set("SSH_CLIENT") && !set("SSH_TTY")
}

/// Opens `page` if this computer has a program for it. The person has the
/// address either way.
pub fn open(page: &str) {
    let mut command = if cfg!(windows) {
        let mut command = Command::new("rundll32");
        command.arg("url.dll,FileProtocolHandler");
        command
    } else if cfg!(target_os = "macos") {
        Command::new("open")
    } else {
        Command::new("xdg-open")
    };
    let _ = command
        .arg(page)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Where the browser brings the answer, and the secrets it is checked by.
pub struct Listener {
    listener: TcpListener,
    port: u16,
    verifier: String,
    state: String,
}

/// What a request to the port was.
enum Arrival {
    Code(String),
    Refused,
}

impl Listener {
    pub fn new() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            port: listener.local_addr()?.port(),
            listener,
            verifier: secret()?,
            state: secret()?,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn state(&self) -> &str {
        &self.state
    }

    pub fn verifier(&self) -> &str {
        &self.verifier
    }

    pub fn challenge(&self) -> String {
        challenge(&self.verifier)
    }

    /// The code, once the person approves.
    pub fn code(self) -> Result<String, Error> {
        let Self {
            listener, state, ..
        } = self;
        let (arrived, arrivals) = mpsc::channel();
        // Keep the listener here so it closes before we exchange the code.
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            let wait = if let Ok((stream, _)) = listener.accept() {
                // A browser may open connections it never uses.
                let (arrived, state) = (arrived.clone(), state.clone());
                thread::spawn(move || {
                    if let Some(arrival) = answer(stream, &state) {
                        let _ = arrived.send(arrival);
                    }
                });
                Duration::ZERO
            } else {
                Duration::from_millis(50)
            };
            match arrivals.recv_timeout(wait) {
                Ok(Arrival::Code(code)) => return Ok(code),
                Ok(Arrival::Refused) => return Err(Error::Other("the sign-in was denied".into())),
                Err(_) => {}
            }
        }
        Err(Error::Other(
            "nobody approved the sign-in in time. To try again, repeat the same login command."
                .into(),
        ))
    }
}

/// Answers one request to the port; the sign-in's answer if it was that.
fn answer(stream: TcpStream, state: &str) -> Option<Arrival> {
    const HEAD_LIMIT: u64 = 16 * 1024;
    let limit = Some(Duration::from_secs(10));
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(limit).ok()?;
    stream.set_write_timeout(limit).ok()?;
    let mut reader = BufReader::new(stream.take(HEAD_LIMIT));
    let mut request = String::new();
    reader.read_line(&mut request).ok()?;
    // The rest of the head is read too: closing on it unread would cut the
    // answer short.
    let mut line = String::new();
    loop {
        reader.read_line(&mut line).ok()?;
        if line == "\r\n" {
            break;
        }
        if !line.ends_with("\r\n") || !line.contains(':') {
            return None;
        }
        line.clear();
    }
    let arrival = read(&request, state);
    let (status, said) = match &arrival {
        Some(Arrival::Code(_)) => (
            "200 OK",
            "You can close this tab and go back to your terminal.",
        ),
        Some(Arrival::Refused) => (
            "200 OK",
            "The sign-in was canceled. You can close this tab.",
        ),
        None => ("404 Not Found", "Nothing is here."),
    };
    let page = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Telmoni CLI</title>\
         <meta name=\"color-scheme\" content=\"light dark\">\
         <body style=\"font:16px system-ui;margin:4rem auto;max-width:32rem;padding:0 1rem\"><p>{said}</p></body></html>"
    );
    let _ = write!(
        reader.get_mut().get_mut(),
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    arrival
}

/// The answer in a request line, if it carries this sign-in's `state`: any
/// page in the browser can send requests here.
fn read(request: &str, state: &str) -> Option<Arrival> {
    let (query, version) = request.strip_prefix("GET /callback?")?.split_once(' ')?;
    if !matches!(version, "HTTP/1.0\r\n" | "HTTP/1.1\r\n") {
        return None;
    }
    let mut matched = false;
    let mut arrival = None;
    for pair in query.split('&') {
        match pair.split_once('=')? {
            ("state", value) if !matched && value == state => matched = true,
            ("code", code)
                if arrival.is_none()
                    && !code.is_empty()
                    && code
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) =>
            {
                arrival = Some(Arrival::Code(code.to_owned()));
            }
            ("error", "access_denied") if arrival.is_none() => arrival = Some(Arrival::Refused),
            ("state" | "code" | "error", _) => return None,
            _ => {}
        }
    }
    if matched { arrival } else { None }
}

/// 32 random bytes, in base64url.
fn secret() -> io::Result<String> {
    let mut bytes = [0; 32];
    rand::fill(&mut bytes).map_err(|_| io::Error::other("no random bytes"))?;
    Ok(base64url(&bytes))
}

/// The S256 challenge of `verifier`.
fn challenge(verifier: &str) -> String {
    base64url(digest::digest(&digest::SHA256, verifier.as_bytes()).as_ref())
}

fn base64url(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let bits = chunk.iter().enumerate().fold(0u32, |bits, (at, byte)| {
            bits | u32::from(*byte) << (16 - 8 * at)
        });
        for letter in 0..=chunk.len() {
            let sextet = bits >> (18 - 6 * letter) & 0x3f;
            text.push(char::from(LETTERS[sextet as usize]));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{Arrival, base64url, challenge, read, secret};

    /// RFC 7636, appendix B.
    #[test]
    fn a_challenge_is_the_verifiers_s256() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        for (bytes, text) in [
            (&b""[..], ""),
            (b"f", "Zg"),
            (b"fo", "Zm8"),
            (b"foo", "Zm9v"),
            (&[0xfb, 0xff], "-_8"),
        ] {
            assert_eq!(base64url(bytes), text);
        }
    }

    #[test]
    fn a_secret_is_fresh_and_43_letters_long() {
        let (one, other) = (secret().unwrap(), secret().unwrap());
        assert_eq!((one.len(), other.len()), (43, 43));
        assert_ne!(one, other);
    }

    #[test]
    fn the_listener_closes_as_soon_as_the_answer_arrives() {
        use std::io::{Read as _, Write as _};

        let listener = super::Listener::new().unwrap();
        let address = listener.listener.local_addr().unwrap();
        let mut browser = super::TcpStream::connect(address).unwrap();
        write!(
            browser,
            "GET /callback?code=abc&state={} HTTP/1.1\r\nHost: localhost\r\n\r\n",
            listener.state()
        )
        .unwrap();
        assert_eq!(listener.code().unwrap(), "abc");
        let mut reply = String::new();
        browser.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("HTTP/1.1 200 "));
        assert!(super::TcpStream::connect(address).is_err());
    }

    #[test]
    fn a_partial_request_is_not_an_answer() {
        use std::{io::Write as _, net::Shutdown};

        let listener = super::Listener::new().unwrap();
        let mut stream =
            super::TcpStream::connect(listener.listener.local_addr().unwrap()).unwrap();
        write!(
            stream,
            "GET /callback?code=abc&state=mine HTTP/1.1\r\nHost: localhost\r\n"
        )
        .unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        assert!(super::answer(listener.listener.accept().unwrap().0, "mine").is_none());
    }

    #[test]
    fn malformed_answers_are_ignored() {
        for request in [
            "GET /callback?code=abc&state=mine broken\r\n",
            "GET /callback?code=abc&state=mine&error=x&error=y HTTP/1.1\r\n",
            "GET /callback?code=a&code=b&state=mine&error=access_denied HTTP/1.1\r\n",
            "GET /callback?error=&state=mine HTTP/1.1\r\n",
            "GET /callback?code=%&state=mine HTTP/1.1\r\n",
        ] {
            assert!(read(request, "mine").is_none(), "{request}");
        }
    }

    #[test]
    fn only_this_sign_ins_answer_is_taken() {
        let code = |request: &str| match read(request, "mine") {
            Some(Arrival::Code(code)) => Some(code),
            _ => None,
        };
        assert_eq!(
            code("GET /callback?code=abc&state=mine HTTP/1.1\r\n").as_deref(),
            Some("abc")
        );
        assert!(matches!(
            read(
                "GET /callback?error=access_denied&state=mine HTTP/1.1\r\n",
                "mine"
            ),
            Some(Arrival::Refused)
        ));
        for request in [
            "",
            "GET / HTTP/1.1",
            "GET /favicon.ico HTTP/1.1",
            "GET /callback?code=abc HTTP/1.1",
            "GET /callback?code=abc&state=theirs HTTP/1.1",
            "GET /callback?error=access_denied&state=theirs HTTP/1.1",
            "GET /callback?code=abc&state=theirs&state=mine HTTP/1.1",
            "GET /callback?code=&state=mine HTTP/1.1",
            "GET /callback?code=a&code=b&state=mine HTTP/1.1",
            "GET /callback?code=a&error=b&state=mine HTTP/1.1",
            "POST /callback?code=abc&state=mine HTTP/1.1",
        ] {
            assert!(read(request, "mine").is_none(), "{request}");
            assert!(
                read(&format!("{request}\r\n"), "mine").is_none(),
                "{request}"
            );
        }
    }
}
