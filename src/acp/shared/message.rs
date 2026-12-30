//! What an agent sends, and why a request came to nothing.

use std::fmt;
use std::time::Duration;

use anyhow::{Result, anyhow};
use serde_json::Value;

use crate::text::printable;

/// What an agent sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// Its answer to the request this client numbered `id`.
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
    /// A request of its own, to be answered under its `id`.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    /// It can say no more, or be told no more: it exited, or closed a pipe.
    Closed,
}

/// Why a request came to nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    /// The agent's own code for it; none when the agent refused nothing, and
    /// what it answered, if it did, is no answer.
    pub code: Option<i64>,
    /// Why, on one line.
    pub message: String,
}

impl RpcError {
    /// The one in `error`, where that says anything. ⚠ By JSON-RPC one has a
    /// code and a message: nothing may rest on the code of another, though
    /// the reason it gives is told.
    pub(crate) fn read(error: &Value) -> Option<Self> {
        let whole = text(error, "message").is_some();
        let code = error.get("code").and_then(Value::as_i64);
        let (code, why) = (code.filter(|_| whole), reason(error));
        (code.is_some() || why.is_some()).then(|| Self {
            code,
            message: why.unwrap_or_else(|| "it gave no reason".to_owned()),
        })
    }

    /// No answer at all, or one that says nothing.
    pub(crate) fn unanswered(why: &str) -> Self {
        Self {
            code: None,
            message: why.to_owned(),
        }
    }
}

/// Why an agent refused a request, on one line, where its `error` says. ⚠ With
/// the official SDKs a failure of the agent's own is an "Internal error", and
/// what went wrong is in `data`: text, or an object that holds it.
fn reason(error: &Value) -> Option<String> {
    fn kept(data: &Value) -> Option<&str> {
        data.as_str().or_else(|| {
            let mut keys = ["details", "message", "error"].into_iter();
            keys.find_map(|key| kept(data.get(key)?))
        })
    }
    let line = |said: Option<&str>| {
        let words: Vec<_> = said.unwrap_or_default().split_whitespace().collect();
        words.join(" ")
    };
    let said = line(error.get("message").unwrap_or(error).as_str());
    let more = line(error.get("data").and_then(kept));
    match (said.as_str(), more.as_str()) {
        ("", "") => None,
        ("", _) => Some(more),
        _ if said.contains(&more) => Some(said),
        _ => Some(format!("{}: {more}", said.trim_end_matches('.'))),
    }
}

/// JSON-RPC's code for a method the receiver does not implement.
pub(crate) const METHOD_NOT_FOUND: Option<i64> = Some(-32601);

/// The protocol's code for a request that needs a sign-in first.
pub const AUTH_REQUIRED: Option<i64> = Some(-32000);

/// The code of an agent's answer to what names something that is not there.
pub const NOT_FOUND: Option<i64> = Some(-32002);

/// What a person does about it. ⚠ A sign-in is theirs to do: this program
/// never starts one.
pub(crate) const TO_SIGN_IN: &str =
    "sign in with the agent's own program, which telmoni agent list shows, then try again";

/// Keep the method and code separate from the agent's words. Only the
/// terminal should show those words, which can identify an account.
#[derive(Debug)]
struct Refused {
    method: &'static str,
    code: Option<i64>,
    why: String,
}

impl std::error::Error for Refused {}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.code != AUTH_REQUIRED {
            return write!(f, "the agent refused {}: {}", self.method, self.why);
        }
        write!(f, "the agent is not signed in: {TO_SIGN_IN}")?;
        let says = self.why.trim_end_matches('.');
        if !says.eq_ignore_ascii_case("authentication required") {
            write!(f, "; it says: {says}")?;
        }
        Ok(())
    }
}

/// Why an agent refused `method` while starting up, in its own words where
/// they say more than its code does. ⚠ The ways to sign in that it lists are
/// not told here: one that is to open no browser leaves some of them out.
pub(crate) fn refused(method: &'static str, refusal: &RpcError) -> anyhow::Error {
    Refused {
        method,
        code: refusal.code,
        why: printable(&refusal.message),
    }
    .into()
}

/// A failed probe as it may be reported to a script.
pub fn probe_problem(error: &anyhow::Error) -> String {
    let Some(refusal) = error.downcast_ref::<Refused>() else {
        return printable(&format!("{error:#}"));
    };
    if refusal.code == AUTH_REQUIRED {
        return "the agent is not signed in".to_owned();
    }
    refusal_summary(refusal.method, refusal.code)
}

pub(super) fn refusal_summary(method: &str, code: Option<i64>) -> String {
    match code {
        Some(code) => format!("the agent refused {method} (JSON-RPC {code})"),
        None => format!("the agent gave no valid answer to {method}"),
    }
}

/// Why an agent that kept quiet for `limit` gave no answer to `method`.
pub(crate) fn unanswered(method: &str, limit: Duration) -> anyhow::Error {
    anyhow!(
        "the agent did not answer {method} in {} seconds",
        limit.as_secs()
    )
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// What `read` makes of each of `all`, a list. ⚠ None where that is none, or
/// where nothing in it can be read: that is no word that there is nothing.
pub(crate) fn each<T, R: IntoIterator<Item = T>>(
    all: &Value,
    read: impl Fn(&Value) -> R,
) -> Option<Vec<T>> {
    let all = all.as_array()?;
    let known: Vec<T> = all.iter().flat_map(read).collect();
    (all.is_empty() || !known.is_empty()).then_some(known)
}
