//! The start of a connection over v1.

use serde_json::{Value, json};

use crate::acp::shared::version::{Initialized, client};
use crate::acp::{Capabilities, Protocol, text};

/// What an agent is offered. Telmoni provides no filesystem, terminal or
/// authentication services. ⚠ An agent may send plans that it updates and
/// removes, and what each model call used, only to a client that says it reads
/// them. The second is a draft of the protocol's: one that does not know it
/// leaves it.
pub(crate) fn params() -> Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
            "plan": {},
            "session": { "tokenUsage": {} },
        },
        "clientInfo": client(),
    })
}

/// What `reply`, which selects v1, says of its agent: every one has sessions.
pub(crate) fn read(mut reply: Value) -> Initialized {
    let can = &reply["agentCapabilities"];
    let session = &can["sessionCapabilities"];
    let prompt = &can["promptCapabilities"];
    let mcp = &can["mcpCapabilities"];
    Initialized {
        protocol: Protocol::V1,
        capabilities: Capabilities {
            sessions: true,
            load_session: can["loadSession"] == true,
            list_sessions: session["list"].is_object(),
            resume_session: session["resume"].is_object(),
            close_session: session["close"].is_object(),
            image: prompt["image"] == true,
            audio: prompt["audio"] == true,
            embedded_context: prompt["embeddedContext"] == true,
            mcp_stdio: true,
            mcp_http: mcp["http"] == true,
            mcp_sse: mcp["sse"] == true,
            ..Capabilities::common(can, session)
        },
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
