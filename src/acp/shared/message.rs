//! What an agent sends, and why a request came to nothing.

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

/// The protocol's code for a request that needs a sign-in first.
pub const AUTH_REQUIRED: Option<i64> = Some(-32000);

/// The code of an agent's answer to what names something that is not there.
pub const NOT_FOUND: Option<i64> = Some(-32002);

/// What a person does about it. ⚠ A sign-in is theirs to do: this program
/// never starts one.
pub(crate) const TO_SIGN_IN: &str =
    "sign in with the agent's own program, which telmoni agent list shows, then try again";

/// Why an agent refused `method` while starting up, in its own words where
/// they say more than its code does. ⚠ The ways to sign in that it lists are
/// not told here: one that is to open no browser leaves some of them out.
pub(crate) fn refused(method: &str, refusal: &RpcError) -> anyhow::Error {
    let why = printable(&refusal.message);
    if refusal.code != AUTH_REQUIRED {
        return anyhow!("the agent refused {method}: {why}");
    }
    let says = why.trim_end_matches('.');
    if says.eq_ignore_ascii_case("authentication required") {
        anyhow!("the agent is not signed in: {TO_SIGN_IN}")
    } else {
        anyhow!("the agent is not signed in: {TO_SIGN_IN}; it says: {says}")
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
