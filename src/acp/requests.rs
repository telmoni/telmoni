//! What the client says to an agent, built from the SDK's types, and how its
//! answers are read.

use std::path::Path;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema as protocol;
use agent_client_protocol::v1::schema::{ClientNotification, ClientRequest};
use anyhow::{Result, bail};
use serde_json::Value;

use super::{Answer, RpcError};
use crate::transport::printable;

/// The version of the protocol the chat reads an agent in: one that
/// selects the second is handed to it as this one (`v2.rs`).
pub const PROTOCOL_VERSION: ProtocolVersion = ProtocolVersion::V1;

/// The notification an agent sends as its turn goes on.
pub const UPDATE: &str = protocol::CLIENT_METHOD_NAMES.session_update;

/// An agent's request for leave to do something.
pub const PERMISSION: &str = protocol::CLIENT_METHOD_NAMES.session_request_permission;

/// `initialize`, which claims no capability: an agent does its own file and command
/// work. The connection sends it offering the protocol's second version.
pub fn initialize() -> ClientRequest {
    let client = protocol::Implementation::new("telmoni", env!("CARGO_PKG_VERSION"));
    ClientRequest::InitializeRequest(
        protocol::InitializeRequest::new(PROTOCOL_VERSION).client_info(client),
    )
}

/// An agent's answer to `initialize`: one in the second version arrives as the first has it.
pub fn started(answer: Answer) -> Result<Box<protocol::InitializeResponse>> {
    match answer {
        Answer::Started(started) => Ok(started),
        _ => bail!("the agent did not answer initialize"),
    }
}

/// An agent's answer to `session/new`.
pub fn opened(answer: Answer) -> Result<Box<protocol::NewSessionResponse>> {
    match answer {
        Answer::Opened(opened) => Ok(opened),
        _ => bail!("the agent opened no session"),
    }
}

/// `session/new` in `cwd`, with no tool server of this client's.
pub fn new_session(cwd: &Path) -> ClientRequest {
    new_session_with_servers(cwd, Vec::new())
}

/// Passes the editor's configured tool servers to each agent working in its thread.
pub(crate) fn new_session_with_servers(
    cwd: &Path,
    servers: Vec<protocol::McpServer>,
) -> ClientRequest {
    ClientRequest::NewSessionRequest(protocol::NewSessionRequest::new(cwd).mcp_servers(servers))
}

/// `session/prompt`: `parts` to `session`, each a text of its own.
pub fn prompt<'a>(session: &str, parts: impl IntoIterator<Item = &'a str>) -> ClientRequest {
    prompt_blocks(
        session,
        parts
            .into_iter()
            .map(protocol::ContentBlock::from)
            .collect(),
    )
}

/// Keeps the content blocks supplied by an editor intact on the way to the agent.
pub(crate) fn prompt_blocks(session: &str, parts: Vec<protocol::ContentBlock>) -> ClientRequest {
    ClientRequest::PromptRequest(protocol::PromptRequest::new(
        protocol::SessionId::new(session),
        parts,
    ))
}

/// `session/cancel`: the turn under way in `session` is to stop.
pub fn cancel(session: &str) -> ClientNotification {
    ClientNotification::CancelNotification(protocol::CancelNotification::new(
        protocol::SessionId::new(session),
    ))
}

/// `session/set_config_option`: `value` for `option` in `session`, its
/// model among them.
pub fn set_option(session: &str, option: &str, value: &str) -> ClientRequest {
    ClientRequest::SetSessionConfigOptionRequest(protocol::SetSessionConfigOptionRequest::new(
        protocol::SessionId::new(session),
        protocol::SessionConfigId::new(option),
        value,
    ))
}

/// `session/set_mode`: how a session's mode is changed where no option
/// holds its modes.
pub fn set_mode(session: &str, mode: &str) -> ClientRequest {
    ClientRequest::SetSessionModeRequest(protocol::SetSessionModeRequest::new(
        protocol::SessionId::new(session),
        protocol::SessionModeId::new(mode),
    ))
}

/// The answer to a permission request that picks its option `option`.
pub fn selected(option: &str) -> protocol::RequestPermissionResponse {
    let picked =
        protocol::SelectedPermissionOutcome::new(protocol::PermissionOptionId::new(option));
    protocol::RequestPermissionResponse::new(protocol::RequestPermissionOutcome::Selected(picked))
}

/// The answer to a permission request nobody will answer.
pub fn cancelled() -> protocol::RequestPermissionResponse {
    protocol::RequestPermissionResponse::new(protocol::RequestPermissionOutcome::Cancelled)
}

/// A turn's end, from the answer to its prompt.
pub(crate) fn turn(result: Result<Answer, RpcError>) -> Result<protocol::PromptResponse, RpcError> {
    match result? {
        Answer::Turn(turn) => Ok(turn),
        Answer::NotInserted => Ok(protocol::PromptResponse::new(
            protocol::StopReason::Cancelled,
        )),
        _ => Err(RpcError::ours(
            "the agent answered something else than its turn",
        )),
    }
}

/// Why a turn ended, as the protocol names it.
pub(crate) fn stopped(reason: protocol::StopReason) -> &'static str {
    match reason {
        protocol::StopReason::EndTurn => "end_turn",
        protocol::StopReason::MaxTokens => "max_tokens",
        protocol::StopReason::MaxTurnRequests => "max_turn_requests",
        protocol::StopReason::Refusal => "refusal",
        protocol::StopReason::Cancelled => "cancelled",
        _ => "other",
    }
}

pub(crate) fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// What an agent calls itself in `started`, its answer to `initialize`.
pub(crate) fn called(started: &protocol::InitializeResponse) -> String {
    let named = started
        .agent_info
        .as_ref()
        .map(|info| info.title.as_deref().unwrap_or(&info.name));
    printable(named.unwrap_or("Agent"))
}
