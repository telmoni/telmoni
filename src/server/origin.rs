//! A server's address: a scheme, a host and a port, and nothing else.

use std::{fmt, net::IpAddr, str::FromStr};

use ureq::http::Uri;

/// Normalised, so each server has one name in the saved sign-ins.
#[derive(Clone, PartialEq, Eq)]
pub struct Origin(String);

impl Origin {
    /// The hosted service.
    pub fn hosted() -> Self {
        Self("https://cloud.telmoni.com".into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Compare IPv6 literals by address while keeping the scheme and port.
    pub fn ipv6_endpoint(&self) -> Option<(&str, std::net::Ipv6Addr, &str)> {
        let (scheme, rest) = self.0.split_once("://[")?;
        let (ip, port) = rest.split_once(']')?;
        Some((scheme, ip.parse().ok()?, port))
    }

    /// Plain HTTP, which [`Origin::from_str`] takes only for this computer.
    pub fn is_loopback_http(&self) -> bool {
        self.0.starts_with("http://")
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for Origin {
    type Err = &'static str;

    /// `telmoni.example.com`, `localhost:3000` or a whole origin. Without a
    /// scheme it is HTTPS, or HTTP on this computer.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        const INVALID: &str = "expected a server's address, such as telmoni.example.com";
        let text = text.trim();
        // `Uri` drops a fragment without a word.
        if text.contains(['#', '?', '@']) {
            return Err(INVALID);
        }
        let (scheme, rest) = match text.split_once("://") {
            Some((scheme, rest)) => (Some(scheme.to_ascii_lowercase()), rest),
            None => (None, text),
        };
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        if rest.contains('/') {
            return Err(INVALID);
        }
        // Parsed with a scheme and path, so a bare name is always a host.
        let uri: Uri = format!("https://{rest}/").parse().map_err(|_| INVALID)?;
        let authority = uri.authority().ok_or(INVALID)?;
        let host = authority.host().to_ascii_lowercase();
        // Read here: `port_u16` takes a port out of range for none.
        let port = match &authority.as_str()[authority.host().len()..] {
            "" => None,
            suffix => {
                let digits = suffix.strip_prefix(':').ok_or(INVALID)?;
                if !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(INVALID);
                }
                Some(
                    digits
                        .parse::<std::num::NonZeroU16>()
                        .map_err(|_| INVALID)?
                        .get(),
                )
            }
        };
        if let Some(ip) = host.strip_prefix('[') {
            ip.strip_suffix(']')
                .ok_or(INVALID)?
                .parse::<std::net::Ipv6Addr>()
                .map_err(|_| INVALID)?;
        } else if host.is_empty() || host.starts_with('.') || host.contains("..") {
            return Err(INVALID);
        }
        let scheme = match scheme.as_deref() {
            Some("https") => "https",
            Some("http") if is_loopback(&host) => "http",
            Some("http") => {
                return Err("use HTTPS: plain HTTP is only for a server on this computer");
            }
            Some(_) => return Err(INVALID),
            None if is_loopback(&host) => "http",
            None => "https",
        };
        let default = if scheme == "https" { 443 } else { 80 };
        Ok(Self(match port.filter(|port| *port != default) {
            Some(port) => format!("{scheme}://{host}:{port}"),
            None => format!("{scheme}://{host}"),
        }))
    }
}

fn is_loopback(host: &str) -> bool {
    host == "localhost"
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::Origin;

    #[test]
    fn an_address_has_one_spelling() {
        for (typed, origin) in [
            ("telmoni.example.com", "https://telmoni.example.com"),
            (
                " HTTPS://Telmoni.Example.com:443/ ",
                "https://telmoni.example.com",
            ),
            (
                "telmoni.example.com:8443",
                "https://telmoni.example.com:8443",
            ),
            ("localhost:3000", "http://localhost:3000"),
            ("http://127.0.0.1:80", "http://127.0.0.1"),
            ("[::1]:3001", "http://[::1]:3001"),
            ("https://localhost", "https://localhost"),
        ] {
            let parsed: Origin = typed.parse().unwrap();
            assert_eq!(parsed.as_str(), origin, "{typed}");
            assert!(parsed.as_str().parse::<Origin>().unwrap() == parsed);
        }
        assert!(Origin::hosted().as_str().parse::<Origin>().unwrap() == Origin::hosted());
    }

    #[test]
    fn plain_http_leaves_this_computer_for_nobody() {
        for typed in [
            "http://telmoni.example.com",
            "http://192.168.1.5:3000",
            "http://localhost.example.com",
            "http://127.0.0.1.example.com",
        ] {
            assert!(typed.parse::<Origin>().is_err(), "{typed}");
        }
    }

    #[test]
    fn anything_past_the_port_is_refused() {
        for typed in [
            "",
            "https://",
            "ftp://telmoni.example.com",
            "https://ada:pw@telmoni.example.com",
            "telmoni.example.com/console",
            "telmoni.example.com//",
            "telmoni.example.com?a=b",
            "telmoni.example.com#a",
            "telmoni.example.com:",
            "telmoni.example.com:0",
            "localhost:+3000",
            "[invalid]:3000",
            "[::1]x3000",
            "[127.0.0.1]",
            "foo..bar",
            "telmoni.example.com:99999",
            "two words",
        ] {
            assert!(typed.parse::<Origin>().is_err(), "{typed}");
        }
    }
}
