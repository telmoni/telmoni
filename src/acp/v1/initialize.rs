//! The start of a connection over v1.

use serde_json::{Value, json};

use crate::acp::shared::version::{Initialized, client};
use crate::acp::{Protocol, text};

/// What an agent is offered. Telmoni provides no filesystem, terminal or
/// authentication services.
pub(crate) fn params() -> Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
        },
        "clientInfo": client(),
    })
}

/// What `reply`, which selects v1, says of its agent: every one has sessions.
pub(crate) fn read(mut reply: Value) -> Initialized {
    let can = &reply["agentCapabilities"];
    Initialized {
        protocol: Protocol::V1,
        auth_status: can["auth"]["status"].is_object(),
        sessions: true,
        session_options: can["sessionCapabilities"]["options"].is_object(),
        info: reply["agentInfo"].take(),
        auth_methods: reply["authMethods"].take(),
    }
}

/// The id of `method`, a way to sign in, where the agent sees to it itself:
/// one that gives no kind is of that one.
pub(crate) fn method_id(method: &Value) -> Option<&str> {
    let its = method.get("type").is_none_or(|kind| kind == "agent");
    text(method, "id").filter(|_| its)
}
