//! The start of a connection over v2.

use anyhow::{Result, ensure};
use serde_json::{Value, json};

use crate::acp::shared::version::{Initialized, client};
use crate::acp::{Protocol, text};

/// What an agent is offered: none of the services v2 lets a client provide.
pub(crate) fn params() -> Value {
    json!({ "protocolVersion": 2, "capabilities": {}, "info": client() })
}

/// What `reply`, which selects v2, says of its agent.
pub(crate) fn read(mut reply: Value) -> Result<Initialized> {
    // Left out, its capabilities are none.
    let can = &reply["capabilities"];
    ensure!(
        (can.is_null() || can.is_object())
            && text(&reply["info"], "name").is_some()
            && text(&reply["info"], "version").is_some(),
        "the agent's ACP v2 initialization needs capabilities, info.name and info.version"
    );
    let session = &can["session"];
    Ok(Initialized {
        protocol: Protocol::V2,
        auth_status: can["auth"]["status"].is_object(),
        sessions: session.is_object(),
        session_options: session["options"].is_object(),
        info: reply["info"].take(),
        auth_methods: reply["authMethods"].take(),
    })
}

/// The id of `method`, a way to sign in, where the agent sees to it itself.
pub(crate) fn method_id(method: &Value) -> Option<&str> {
    let its = text(method, "type") == Some("agent");
    text(method, "methodId").filter(|_| its)
}

/// Whether `reply` selects v2 with nothing in it that is v2's. ⚠ An agent that
/// speaks v1 alone may answer with whatever version it was sent, and v1 needs
/// no more in an answer than that: the example of ACP's Python SDK did so.
pub(crate) fn only_repeats(reply: &Value) -> bool {
    reply["protocolVersion"] == 2
        && ["info", "capabilities"]
            .iter()
            .all(|&key| reply[key].is_null())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v2 gives each way to sign in a kind: without one, or with another,
    /// it is not the agent's own.
    #[test]
    fn only_a_way_to_sign_in_that_says_so_is_the_agents_own() {
        for (method, id) in [
            (json!({ "type": "agent", "methodId": "plan" }), Some("plan")),
            (json!({ "methodId": "plan" }), None),
            (json!({ "type": "terminal", "methodId": "plan" }), None),
            (json!({ "type": "agent", "id": "plan" }), None),
        ] {
            assert_eq!(method_id(&method), id, "{method}");
        }
    }
}
