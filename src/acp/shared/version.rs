//! One negotiation per connection, shared by probes and chat sessions.

use anyhow::{Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::message::{RpcError, refused};
use crate::acp::{v1, v2};

/// A major version of ACP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    V1 = 1,
    V2 = 2,
}

/// The versions an agent may select from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offered {
    /// This one, and any before it.
    UpTo(Protocol),
    /// This one alone, as the person set for the agent: one that will not
    /// have it is not spoken to in another.
    Only(Protocol),
}

impl Offered {
    fn highest(self) -> Protocol {
        let (Self::UpTo(highest) | Self::Only(highest)) = self;
        highest
    }

    fn has(self, selected: Protocol) -> bool {
        match self {
            Self::UpTo(highest) => selected <= highest,
            Self::Only(one) => selected == one,
        }
    }

    /// What helps where an agent speaks none of them.
    fn unmet(self) -> &'static str {
        match self {
            Self::UpTo(_) => NEEDS_V2,
            Self::Only(Protocol::V1) => {
                "the agent does not speak ACP v1, the only version you set for it: \
                 telmoni agent protocol changes that"
            }
            Self::Only(Protocol::V2) => {
                "the agent does not speak ACP v2, the only version you set for it: \
                 telmoni agent protocol changes that"
            }
        }
    }
}

/// Why an agent that speaks v2 alone is of no use where that is not offered.
const NEEDS_V2: &str = "the agent needs ACP v2, which is in preview: TELMONI_ACP_V2=1 turns it on";

/// The answer of an agent that speaks no version as low as the one offered.
const NO_SUCH_VERSION: i64 = -32022;

/// A successful handshake with an endpoint that cannot open a chat.
pub const NO_SESSIONS: &str = "the agent does not support ACP sessions";

/// What an agent is told of this program.
pub(crate) fn client() -> Value {
    json!({ "name": "telmoni", "version": env!("CARGO_PKG_VERSION") })
}

impl Protocol {
    /// What an agent is sent where this is the highest it may select. ⚠ One
    /// that speaks v1 alone reads the same request, and finds nothing of its
    /// own in what v2 has: what v1 has instead stands beside that. By the
    /// protocol a v2 agent passes over what it does not know.
    fn params(self) -> Value {
        match self {
            Self::V1 => v1::params(),
            Self::V2 => {
                let (mut params, mut v1) = (v2::params(), v1::params());
                for key in ["clientCapabilities", "clientInfo"] {
                    params[key] = v1[key].take();
                }
                params
            }
        }
    }

    /// The id of `method`, a way to sign in, where the agent sees to it
    /// itself.
    pub(super) fn method_id(self, method: &Value) -> Option<&str> {
        match self {
            Self::V1 => v1::method_id(method),
            Self::V2 => v2::method_id(method),
        }
    }
}

/// Only a successful reply with an explicit supported integer selects a version.
fn check_version(result: &Value) -> Result<Protocol> {
    match result.get("protocolVersion").and_then(Value::as_u64) {
        Some(1) => Ok(Protocol::V1),
        Some(2) => Ok(Protocol::V2),
        Some(other) => {
            bail!("the agent selected ACP version {other}, but Telmoni supports versions 1 and 2")
        }
        None => bail!("the agent did not return an integer protocolVersion"),
    }
}

/// What the agent supports on this connection, including the guarantees of
/// the agreed protocol. A live session reports its own models and modes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub sessions: bool,
    pub auth_status: bool,
    /// Whether choices can be asked for before opening a session.
    pub session_options: bool,
    pub load_session: bool,
    pub list_sessions: bool,
    pub resume_session: bool,
    pub close_session: bool,
    pub delete_session: bool,
    pub session_title: bool,
    pub additional_directories: bool,
    pub system_prompt: bool,
    pub override_system_prompt: bool,
    pub image: bool,
    pub audio: bool,
    pub embedded_context: bool,
    pub mcp_stdio: bool,
    pub mcp_http: bool,
    pub mcp_sse: bool,
}

impl Capabilities {
    /// The markers that have the same shape in both versions. An extension
    /// can add fields to a marker, but only an object indicates support.
    pub(crate) fn common(agent: &Value, session: &Value) -> Self {
        let prompt = &session["systemPrompt"];
        Self {
            auth_status: agent["auth"]["status"].is_object(),
            session_options: session["options"].is_object(),
            delete_session: session["delete"].is_object(),
            session_title: session["title"].is_object(),
            additional_directories: session["additionalDirectories"].is_object(),
            system_prompt: prompt.is_object(),
            override_system_prompt: prompt["mode"]["override"].is_object(),
            ..Self::default()
        }
    }
}

/// How an agent opens a session again that it had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reopens {
    /// As it was left, telling nothing of what was said there.
    Resumes,
    /// Telling all of that again first, up to its answer.
    Loads,
}

impl Reopens {
    pub(crate) fn method(self) -> &'static str {
        match self {
            Self::Resumes => "session/resume",
            Self::Loads => "session/load",
        }
    }
}

impl Capabilities {
    /// How it opens a session again: none where it cannot.
    pub(crate) fn reopens(&self) -> Option<Reopens> {
        match (self.resume_session, self.load_session) {
            (true, _) => Some(Reopens::Resumes),
            (false, true) => Some(Reopens::Loads),
            (false, false) => None,
        }
    }
}

/// What an agent said of itself as the version was agreed.
pub(crate) struct Initialized {
    pub protocol: Protocol,
    pub info: Value,
    pub auth_methods: Value,
    pub capabilities: Capabilities,
}

/// Agrees the version with an agent, one of those `offered`. A v1 selection
/// already completes initialization. Where v2 is offered, an agent that
/// rejects these parameters (-32602), or repeats the version and says nothing
/// in v2's shape, knows the old format alone: a second request, in that, goes
/// to it where v1 is offered too.
pub(crate) fn initialize(
    offered: Offered,
    mut send: impl FnMut(Value) -> Result<Result<Value, RpcError>>,
) -> Result<Initialized> {
    let highest = offered.highest();
    let first = send(highest.params())?;
    let old = highest == Protocol::V2
        && match &first {
            Ok(reply) => v2::only_repeats(reply),
            Err(error) => error.code == Some(-32602),
        };
    ensure!(!old || offered.has(Protocol::V1), offered.unmet());
    let answer = if old {
        send(Protocol::V1.params())?
    } else {
        first
    };
    let reply = answer.map_err(|why| {
        if highest == Protocol::V1 && why.code == Some(NO_SUCH_VERSION) {
            anyhow!(offered.unmet())
        } else {
            refused("initialize", &why)
        }
    })?;
    let protocol = check_version(&reply)?;
    ensure!(offered.has(protocol), offered.unmet());
    ensure!(
        !old || protocol == Protocol::V1,
        "the agent selected ACP version 2 after a version 1 request"
    );
    match protocol {
        Protocol::V1 => Ok(v1::read(reply)),
        Protocol::V2 => v2::read(reply),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_reply_never_selects_a_version_or_triggers_a_retry() {
        for reply in [
            json!({}),
            json!({"protocolVersion":null}),
            json!({"protocolVersion":false}),
            json!({"protocolVersion":"1"}),
            json!({"protocolVersion":0}),
            json!({"protocolVersion":-1}),
            json!({"protocolVersion":1.5}),
            json!({"protocolVersion":3}),
            json!({"protocolVersion":2,"capabilities":{},"info":{"version":"1.2"}}),
            json!({"protocolVersion":2,"capabilities":{},"info":{"name":"agent"}}),
            json!({"protocolVersion":2,"capabilities":{},"info":{"name":false,"version":"1.2"}}),
            json!({"protocolVersion":2,"capabilities":{},"info":{"name":"agent","version":1}}),
            json!({"protocolVersion":2,"info":{"name":"agent","version":"1.2"},"capabilities":false}),
        ] {
            let mut requests = 0;
            let result = initialize(Offered::UpTo(Protocol::V2), |_| {
                requests += 1;
                Ok(Ok(reply.clone()))
            });
            assert!(result.is_err(), "{reply}");
            assert_eq!(requests, 1);
        }
    }

    /// An agent that is to use one version alone is asked once, for that, and
    /// never spoken to in the other: neither one below it, nor the old format
    /// for one that knows no other.
    #[test]
    fn an_agent_held_to_one_version_is_offered_no_other() {
        let refusal = |code| {
            Err(RpcError {
                code: Some(code),
                message: "no".to_owned(),
            })
        };
        let v1 = json!({"protocolVersion":1});
        let v2 = json!({"protocolVersion":2,"info":{"name":"v2","version":"1"},"capabilities":{}});
        for (only, answer, agreed) in [
            (Protocol::V1, Ok(v1.clone()), true),
            (Protocol::V1, Ok(v2.clone()), false),
            (Protocol::V1, refusal(NO_SUCH_VERSION), false),
            (Protocol::V2, Ok(v2), true),
            (Protocol::V2, Ok(v1), false),
            (Protocol::V2, Ok(json!({"protocolVersion":2})), false),
            (Protocol::V2, refusal(-32602), false),
        ] {
            let mut asked = Vec::new();
            let result = initialize(Offered::Only(only), |params| {
                asked.push(params["protocolVersion"].clone());
                Ok(answer.clone())
            });
            let expected = if agreed {
                Ok(only)
            } else {
                Err(format!(
                    "the agent does not speak ACP v{}, the only version you set for it: \
                     telmoni agent protocol changes that",
                    only as u64
                ))
            };
            let result = result.map(|started| started.protocol);
            assert_eq!(
                result.map_err(|why| why.to_string()),
                expected,
                "{answer:?}"
            );
            assert_eq!(asked, [json!(only as u64)], "{answer:?}");
        }
    }
}
