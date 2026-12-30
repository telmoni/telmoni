//! One negotiation per connection, shared by probes and chat sessions.

use anyhow::{Result, anyhow, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};

use super::message::{RpcError, refused};
use crate::acp::{v1, v2};

/// A major version of ACP: the highest offered to an agent, or the one it
/// selected on this connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Protocol {
    V1 = 1,
    V2 = 2,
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
    /// What an agent is sent where this is the highest it may select.
    fn params(self) -> Value {
        match self {
            Self::V1 => v1::params(),
            Self::V2 => v2::params(),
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

/// What an agent said of itself as the version was agreed.
pub(crate) struct Initialized {
    pub protocol: Protocol,
    pub info: Value,
    pub auth_methods: Value,
    pub capabilities: Capabilities,
}

/// Agrees the version with an agent, `offered` the highest it may select. A v1
/// selection already completes initialization. Where v2 is offered, a second
/// request, in the old format, goes only to an agent that rejects these
/// parameters (-32602), or repeats the version and says nothing in v2's shape.
pub(crate) fn initialize(
    offered: Protocol,
    mut send: impl FnMut(Value) -> Result<Result<Value, RpcError>>,
) -> Result<Initialized> {
    let first = send(offered.params())?;
    let retry = offered == Protocol::V2
        && match &first {
            Ok(reply) => v2::only_repeats(reply),
            Err(error) => error.code == Some(-32602),
        };
    let answer = if retry {
        send(Protocol::V1.params())?
    } else {
        first
    };
    let reply = answer.map_err(|why| {
        if offered == Protocol::V1 && why.code == Some(NO_SUCH_VERSION) {
            anyhow!(NEEDS_V2)
        } else {
            refused("initialize", &why)
        }
    })?;
    let protocol = check_version(&reply)?;
    ensure!(protocol <= offered, NEEDS_V2);
    ensure!(
        !retry || protocol == Protocol::V1,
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
            let result = initialize(Protocol::V2, |_| {
                requests += 1;
                Ok(Ok(reply.clone()))
            });
            assert!(result.is_err(), "{reply}");
            assert_eq!(requests, 1);
        }
    }

    /// Where v2 is not turned on, v1 is offered, in its own shape and once. An
    /// agent that will not have it is told of with what would help.
    #[test]
    fn v1_alone_is_offered_where_v2_is_not_turned_on() {
        let refusal = |code| {
            Err(RpcError {
                code: Some(code),
                message: "no".to_owned(),
            })
        };
        for (answer, outcome) in [
            (Ok(json!({"protocolVersion":1})), Ok(Protocol::V1)),
            (Ok(json!({"protocolVersion":2})), Err(NEEDS_V2)),
            (
                Ok(json!({"protocolVersion":2,"info":{"name":"v2","version":"1"}})),
                Err(NEEDS_V2),
            ),
            (refusal(-32022), Err(NEEDS_V2)),
            (refusal(-32602), Err("the agent refused initialize: no")),
        ] {
            let mut offered = Vec::new();
            let result = initialize(Protocol::V1, |params| {
                offered.push(params);
                Ok(answer.clone())
            });
            let result = result.map(|started| started.protocol);
            let result = result.map_err(|why| why.to_string());
            assert_eq!(result, outcome.map_err(str::to_owned), "{answer:?}");
            assert_eq!(offered.len(), 1, "{answer:?}");
            let keys: Vec<_> = offered[0].as_object().unwrap().keys().collect();
            assert_eq!(
                keys,
                ["clientCapabilities", "clientInfo", "protocolVersion"]
            );
            assert_eq!(offered[0]["protocolVersion"], 1);
        }
    }

    /// An agent that repeats the version it is offered, in v1's shape, is
    /// asked for v1: once, and it has to say so then.
    #[test]
    fn v2_in_the_shape_of_v1_is_asked_for_v1_once() {
        for shape in [
            json!({"agentInfo":{"name":"v1","version":"1.2"}}),
            json!({"agentCapabilities":{},"info":null}),
            json!({"authMethods":[]}),
            json!({}),
        ] {
            for (second, selects) in [(1, Some(Protocol::V1)), (2, None)] {
                let mut offered = Vec::new();
                let result = initialize(Protocol::V2, |params| {
                    offered.push(params["protocolVersion"].as_u64().unwrap());
                    let mut reply = shape.clone();
                    reply["protocolVersion"] = json!(if offered.len() == 1 { 2 } else { second });
                    Ok(Ok(reply))
                });
                let selected = result.ok().map(|started| started.protocol);
                assert_eq!(selected, selects, "{shape}");
                assert_eq!(offered, [2, 1], "{shape}");
            }
        }
    }

    #[test]
    fn the_reply_cannot_exceed_the_version_offered_on_retry() {
        let mut replies = [
            Err(RpcError {code: Some(-32602), message: "invalid params".to_owned()}),
            Ok(json!({"protocolVersion":2,"info":{"name":"agent","version":"1.2"},"capabilities":{}})),
        ].into_iter();
        let result = initialize(Protocol::V2, |_| Ok(replies.next().unwrap()));
        assert!(result.is_err());
        assert!(replies.next().is_none());
    }
}
