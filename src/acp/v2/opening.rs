//! What opens a connection and a session, each as the other version has it.

use agent_client_protocol::Error;
use agent_client_protocol::v2::schema;

use super::same;
use crate::acp::protocol;

/// An answer to `initialize` in the second version, as the first has it.
pub(super) fn started_as_first(
    started: &schema::InitializeResponse,
) -> protocol::InitializeResponse {
    let mut capabilities = protocol::AgentCapabilities::new();
    if let Some(auth) = started.capabilities.auth.as_ref().and_then(same) {
        capabilities.auth = auth;
    }
    capabilities.session_capabilities.options = started
        .capabilities
        .session
        .as_ref()
        .and_then(|session| session.options.as_ref())
        .and_then(same);
    let auth_methods = started
        .auth_methods
        .iter()
        .filter_map(|method| {
            let id = method.method_id().0.clone();
            match method {
                schema::AuthMethod::Agent(auth) => Some(protocol::AuthMethod::Agent(
                    protocol::AuthMethodAgent::new(id, &auth.name)
                        .description(auth.description.clone())
                        .meta(auth.meta.clone()),
                )),
                schema::AuthMethod::Terminal(auth) => Some(protocol::AuthMethod::Terminal(
                    protocol::AuthMethodTerminal::new(id, &auth.name)
                        .description(auth.description.clone())
                        .args(auth.args.clone())
                        .env(
                            auth.env
                                .iter()
                                .map(|var| (var.name.clone(), var.value.clone()))
                                .collect(),
                        )
                        .meta(auth.meta.clone()),
                )),
                _ => None,
            }
        })
        .collect();
    protocol::InitializeResponse::new(started.protocol_version)
        .agent_capabilities(capabilities)
        .auth_methods(auth_methods)
        .agent_info(same::<_, protocol::Implementation>(&started.info))
        .meta(started.meta.clone())
}

/// An answer to `session/new` in the second version, as the first has it.
pub(super) fn opened_as_first(opened: schema::NewSessionResponse) -> protocol::NewSessionResponse {
    protocol::NewSessionResponse::new(protocol::SessionId::new(opened.session_id.0))
        .config_options(options_as_first(opened.config_options))
        .meta(opened.meta)
}

/// Stdio servers acquire an explicit transport tag in the second version.
pub(super) fn new_session_as_second(
    mut request: protocol::NewSessionRequest,
    mcp: Option<&schema::McpCapabilities>,
) -> Result<schema::NewSessionRequest, Error> {
    let servers = std::mem::take(&mut request.mcp_servers)
        .into_iter()
        .map(|server| match server {
            protocol::McpServer::Stdio(server) if mcp.is_some_and(|caps| caps.stdio.is_some()) => {
                same(&server)
                    .map(schema::McpServer::Stdio)
                    .ok_or_else(Error::invalid_params)
            }
            protocol::McpServer::Http(server) if mcp.is_some_and(|caps| caps.http.is_some()) => {
                same(&server)
                    .map(schema::McpServer::Http)
                    .ok_or_else(Error::invalid_params)
            }
            _ => Err(Error::invalid_params()
                .data("the agent does not advertise the requested MCP transport")),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(same::<_, schema::NewSessionRequest>(&request)
        .ok_or_else(Error::invalid_params)?
        .mcp_servers(servers))
}

/// A session's options, which the second version ids under another name.
pub(super) fn options_as_first(
    options: Vec<schema::SessionConfigOption>,
) -> Vec<protocol::SessionConfigOption> {
    options
        .into_iter()
        .filter_map(|option| {
            let id = protocol::SessionConfigId::new(option.config_id.0);
            let kind = match option.kind {
                schema::SessionConfigKind::Select(select) => {
                    let options = match select.options {
                        schema::SessionConfigSelectOptions::Grouped(groups) => {
                            let groups = groups
                                .into_iter()
                                .map(|group| {
                                    Some(
                                        protocol::SessionConfigSelectGroup::new(
                                            group.group_id.0,
                                            group.name,
                                            same(&group.options)?,
                                        )
                                        .meta(group.meta),
                                    )
                                })
                                .collect::<Option<Vec<_>>>()?;
                            protocol::SessionConfigSelectOptions::Grouped(groups)
                        }
                        other => same(&other)?,
                    };
                    protocol::SessionConfigKind::Select(protocol::SessionConfigSelect::new(
                        select.current_value.0,
                        options,
                    ))
                }
                other => same(&other)?,
            };
            let mut first = protocol::SessionConfigOption::new(id, option.name, kind);
            first.description = option.description;
            first.category = option.category.as_ref().and_then(same);
            first.meta = option.meta;
            Some(first)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The ways to sign in an agent names reach the chat as the first version has them.
    #[test]
    fn second_version_sign_in_methods_are_read_as_the_first_has_them() {
        let started: schema::InitializeResponse = serde_json::from_value(json!({
            "protocolVersion": 2,
            "info": { "name": "fake", "version": "2.0" },
            "capabilities": {},
            "authMethods": [
                { "type": "agent", "methodId": "browser", "name": "Sign in",
                  "description": "In a browser" },
                { "type": "terminal", "methodId": "login", "name": "Log in", "args": ["login"],
                  "env": [{ "name": "MODE", "value": "device" }] },
                { "type": "later", "methodId": "unknown", "name": "Not read" },
            ],
        }))
        .unwrap();
        let first = serde_json::to_value(started_as_first(&started).auth_methods).unwrap();
        assert_eq!(
            first,
            json!([
                { "id": "browser", "name": "Sign in", "description": "In a browser" },
                { "type": "terminal", "id": "login", "name": "Log in", "args": ["login"],
                  "env": { "MODE": "device" } },
            ])
        );
    }
}
