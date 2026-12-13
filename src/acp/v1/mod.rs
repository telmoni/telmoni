//! ACP v1 connections to workers and editors.

pub(super) mod asking;
pub(crate) mod editor;
pub(super) mod offers;
pub(super) mod requests;
mod session;

use std::sync::{Arc, Mutex};

pub use agent_client_protocol::v1::schema as protocol;
use agent_client_protocol::v1::{ConnectionTo, Dispatch};
use agent_client_protocol::{Client, Handled};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use protocol::{ClientNotification, ClientRequest};
use serde::Deserialize;
use tracing::debug;

use super::{Answer, Incoming, Outgoing, RpcError, Sink, send_response};
use session::{Session, ToSession};

enum SessionState {
    Idle,
    Opening {
        request: u64,
        updates: Vec<protocol::SessionNotification>,
    },
    Open(protocol::SessionId),
}

/// The connection in the protocol's first version.
pub(super) async fn hold(
    transport: impl agent_client_protocol::ConnectTo<Client> + 'static,
    mut outgoing: impl futures::Stream<Item = Outgoing> + Unpin,
    sink: Sink,
) -> Result<(), agent_client_protocol::Error> {
    let unasked = Arc::clone(&sink);
    let state = Arc::new(Mutex::new(SessionState::Idle));
    let routing = Arc::clone(&state);
    let answers = Arc::clone(&sink);
    Client
        .v1()
        .on_receive_dispatch(
            async move |dispatch: Dispatch, _connection| outside(dispatch, &unasked, &routing),
            agent_client_protocol::on_receive_dispatch!(),
        )
        .connect_with(transport, async move |connection| {
            // The one session this agent holds, and the prompts sent it.
            let mut prompts: Option<UnboundedSender<ToSession>> = None;
            // Each queued or unanswered prompt holds a clone until its response or disconnect.
            let pending = Arc::new(());
            let next_permission = Arc::default();
            loop {
                let next = futures::future::select(
                    outgoing.next(),
                    Box::pin(connection.incoming_closed()),
                );
                let futures::future::Either::Left((Some(message), _)) = next.await else {
                    return Ok(());
                };
                match message {
                    Outgoing::Request(id, request) => match *request {
                        ClientRequest::NewSessionRequest(request) => {
                            if Arc::strong_count(&pending) > 1 {
                                send_response(
                                    &answers,
                                    id,
                                    Err(agent_client_protocol::Error::invalid_request()),
                                );
                                continue;
                            }
                            *state
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                SessionState::Opening {
                                    request: id,
                                    updates: Vec::new(),
                                };
                            let (sender, sent) = unbounded();
                            prompts = Some(sender);
                            let session = Session {
                                sink: Arc::clone(&answers),
                                asks: Default::default(),
                                next_permission: Arc::clone(&next_permission),
                                state: Arc::clone(&state),
                            };
                            let opening = connection.build_session_from(request);
                            connection.spawn(session.hold(id, opening, sent))?;
                        }
                        ClientRequest::PromptRequest(request) => {
                            let sent = prompts.as_ref().is_some_and(|prompts| {
                                prompts
                                    .unbounded_send(ToSession::Prompt(
                                        id,
                                        request,
                                        Arc::clone(&pending),
                                    ))
                                    .is_ok()
                            });
                            if !sent {
                                let result = Err(RpcError::ours("no session to prompt"));
                                answers(Incoming::Response { id, result });
                            }
                        }
                        request => put(&connection, id, request, &answers)?,
                    },
                    // Through its session, so it follows the prompt it stops.
                    Outgoing::Notify(ClientNotification::CancelNotification(cancel)) => {
                        if let Some(prompts) = &prompts {
                            let _ = prompts.unbounded_send(ToSession::Cancel(cancel));
                        }
                    }
                    Outgoing::Notify(_) => {}
                    // As a cancel goes: in the order the chat sent them.
                    Outgoing::Answer(id, answer) => {
                        if let Some(prompts) = &prompts {
                            let _ = prompts.unbounded_send(ToSession::Answer(id, answer));
                        }
                    }
                }
            }
        })
        .await
}

/// Sends `request`, one that opens no session and is no prompt, and has its
/// answer said as the response to `id`.
fn put(
    connection: &ConnectionTo<agent_client_protocol::Agent>,
    id: u64,
    request: ClientRequest,
    sink: &Sink,
) -> Result<(), agent_client_protocol::Error> {
    let sink = Arc::clone(sink);
    let said = move |result: Result<Answer, agent_client_protocol::Error>| {
        send_response(&sink, id, result);
        Ok(())
    };
    match request {
        ClientRequest::InitializeRequest(request) => connection
            .send_request(request)
            .on_receiving_result(async move |result| {
                said(result.map(|started| Answer::Started(Box::new(started))))
            }),
        ClientRequest::SetSessionConfigOptionRequest(request) => connection
            .send_request(request)
            .on_receiving_result(async move |result| {
                said(result.map(|set| Answer::Options(set.config_options)))
            }),
        ClientRequest::SetSessionModeRequest(request) => connection
            .send_request(request)
            .on_receiving_result(async move |result| said(result.map(|_| Answer::ModeSet))),
        ClientRequest::AuthStatusRequest(request) => connection
            .send_request(request)
            .on_receiving_result(async move |result| {
                said(result.map(|status| Answer::SignIn(status.state)))
            }),
        ClientRequest::SessionOptionsRequest(request) => connection
            .send_request(request)
            .on_receiving_result(async move |result| {
                said(result.map(|offers| Answer::Offers(Box::new(offers))))
            }),
        _ => said(Err(agent_client_protocol::Error::method_not_found())),
    }
}

/// What reaches the connection outside a session: the agent's word on its
/// sign-in is kept, and a message for a session waits for that session.
fn outside(
    dispatch: Dispatch,
    sink: &Sink,
    state: &Mutex<SessionState>,
) -> Result<Handled<Dispatch>, agent_client_protocol::Error> {
    let sessions = |message: &agent_client_protocol::UntypedMessage| {
        message.params().get("sessionId").is_some()
    };
    match dispatch {
        Dispatch::Notification(message) if sessions(&message) => {
            let mut route = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match &mut *route {
                SessionState::Opening { updates, .. } => {
                    updates.extend(session::notification(message));
                    Ok(Handled::Yes)
                }
                SessionState::Open(id)
                    if crate::text(message.params(), "sessionId") == Some(id.0.as_ref()) =>
                {
                    Ok(Handled::No {
                        message: Dispatch::Notification(message),
                        retry: false,
                    })
                }
                _ => Ok(Handled::Yes),
            }
        }
        Dispatch::Request(message, responder) if sessions(&message) => {
            let opening = matches!(
                *state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                SessionState::Opening { .. }
            );
            Ok(Handled::No {
                message: Dispatch::Request(message, responder),
                retry: opening,
            })
        }
        Dispatch::Notification(message) => {
            let (method, params) = message.into_parts();
            if method == protocol::CLIENT_METHOD_NAMES.auth_status_update
                && let Ok(said) = protocol::AuthStatusUpdateNotification::deserialize(params)
            {
                sink(Incoming::SignIn(said.state));
            } else {
                debug!("a notification this client does not read, skipped");
            }
            Ok(Handled::Yes)
        }
        Dispatch::Request(_, responder) => {
            debug!("a request this client does not serve");
            responder.respond_with_error(agent_client_protocol::Error::method_not_found())?;
            Ok(Handled::Yes)
        }
        Dispatch::Response(result, router) => {
            router.route_with_result(result)?;
            Ok(Handled::Yes)
        }
    }
}
