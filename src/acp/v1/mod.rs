//! ACP v1 connections to workers and editors.

pub(crate) mod editor;
pub(super) mod offers;
pub(super) mod requests;
mod session;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub use agent_client_protocol::v1::schema as protocol;
use agent_client_protocol::v1::{ConnectionTo, Dispatch, Responder};
use agent_client_protocol::{Client, Handled};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use protocol::{ClientNotification, ClientRequest};
use serde::Deserialize;
use tracing::debug;

use super::{Answer, Incoming, Outgoing, RpcError, Sink, send_response};
use session::{Session, ToSession};

/// The agent's permission requests still to be answered, by their ids.
type Asks = Arc<Mutex<HashMap<String, Responder<protocol::RequestPermissionResponse>>>>;

/// The connection in the protocol's first version.
pub(super) async fn hold(
    transport: impl agent_client_protocol::ConnectTo<Client> + 'static,
    mut outgoing: impl futures::Stream<Item = Outgoing> + Unpin,
    sink: Sink,
) -> Result<(), agent_client_protocol::Error> {
    let asks = Asks::default();
    let (unasked, asked) = (Arc::clone(&sink), Arc::clone(&asks));
    let open = Arc::new(AtomicBool::new(false));
    let opened = Arc::clone(&open);
    let answers = Arc::clone(&sink);
    Client
        .v1()
        .on_receive_dispatch(
            async move |dispatch: Dispatch, _connection| {
                outside(dispatch, &unasked, opened.load(Ordering::SeqCst))
            },
            agent_client_protocol::on_receive_dispatch!(),
        )
        .connect_with(transport, async move |connection| {
            // The one session this agent holds, and the prompts sent it.
            let mut prompts: Option<UnboundedSender<ToSession>> = None;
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
                            let (sender, sent) = unbounded();
                            prompts = Some(sender);
                            let session = Session {
                                sink: Arc::clone(&answers),
                                asks: Arc::clone(&asked),
                                open: Arc::clone(&open),
                            };
                            let opening = connection.build_session_from(request);
                            connection.spawn(session.hold(id, opening, sent))?;
                        }
                        ClientRequest::PromptRequest(request) => {
                            let sent = prompts.as_ref().is_some_and(|prompts| {
                                prompts
                                    .unbounded_send(ToSession::Prompt(id, request))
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
    open: bool,
) -> Result<Handled<Dispatch>, agent_client_protocol::Error> {
    let sessions = |message: &agent_client_protocol::UntypedMessage| {
        message.params().get("sessionId").is_some()
    };
    match dispatch {
        Dispatch::Notification(message) if sessions(&message) && open => Ok(Handled::No {
            message: Dispatch::Notification(message),
            retry: true,
        }),
        // What an agent says of a session before it has opened it is kept.
        Dispatch::Notification(message) if sessions(&message) => {
            session::update(message, sink);
            Ok(Handled::Yes)
        }
        Dispatch::Request(message, responder) if sessions(&message) => Ok(Handled::No {
            message: Dispatch::Request(message, responder),
            retry: true,
        }),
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
