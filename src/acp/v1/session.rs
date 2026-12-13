//! A v1 session delivers prompts, replies and permission decisions in order.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use agent_client_protocol::v1::{Dispatch, SessionMessage};
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use serde::Deserialize;
use serde_json::Value;
use tracing::debug;

use super::Asks;
use crate::acp::{Answer, Incoming, PERMISSION, Sink, UPDATE, protocol, send_response};

/// What the connection hands the session to send, in order.
pub(super) enum ToSession {
    Prompt(u64, protocol::PromptRequest),
    Cancel(protocol::CancelNotification),
    /// The answer to the agent's permission request of that id.
    Answer(Value, protocol::RequestPermissionResponse),
}

/// The agent's session, the SDK's, and where what it says goes.
pub(super) struct Session {
    pub(super) sink: Sink,
    pub(super) asks: Asks,
    /// Set once the session is open, and what it says comes through it.
    pub(super) open: Arc<AtomicBool>,
}

impl Session {
    /// Opens the session, says its opening as the response to `id`, then
    /// passes on what the agent says in it and sends it each prompt.
    pub(super) async fn hold(
        self,
        id: u64,
        opening: agent_client_protocol::v1::SessionBuilder<agent_client_protocol::Agent>,
        mut prompts: UnboundedReceiver<ToSession>,
    ) -> Result<(), agent_client_protocol::Error> {
        let mut session = match opening.block_task().start_session().await {
            Ok(setup) => {
                self.open.store(true, Ordering::SeqCst);
                send_response(&self.sink, id, Ok(Answer::Opened(Box::new(setup.response))));
                setup.session
            }
            Err(refusal) => {
                send_response(&self.sink, id, Err(refusal));
                return Ok(());
            }
        };
        // The prompts sent and not yet answered, oldest first.
        let mut turns = std::collections::VecDeque::new();
        loop {
            let next = {
                let said = Box::pin(session.read_update());
                match futures::future::select(prompts.next(), said).await {
                    futures::future::Either::Left((prompt, _)) => Err(prompt),
                    futures::future::Either::Right((said, _)) => Ok(said),
                }
            };
            match next {
                Err(Some(ToSession::Prompt(id, prompt))) => {
                    turns.push_back(id);
                    session.send_prompt_blocks(prompt.prompt)?;
                }
                Err(Some(ToSession::Cancel(cancel))) => {
                    session.connection().send_notification(cancel)?;
                }
                Err(Some(ToSession::Answer(id, answer))) => {
                    let asked = self.asks.lock().ok();
                    if let Some(responder) = asked.and_then(|mut asks| asks.remove(&id.to_string()))
                    {
                        responder.respond(answer)?;
                    }
                }
                Ok(Ok(SessionMessage::Message(said))) => self.said(said)?,
                Ok(Ok(SessionMessage::PromptResponse(turn))) => {
                    let Some(id) = turns.pop_front() else {
                        continue;
                    };
                    send_response(&self.sink, id, turn.map(Answer::Turn));
                }
                Err(None) | Ok(_) => return Ok(()),
            }
        }
    }

    /// One thing the agent said in the session, read as the protocol types
    /// it: what the types do not take is skipped, or refused if it asks.
    fn said(
        &self,
        said: agent_client_protocol::v1::Dispatch,
    ) -> Result<(), agent_client_protocol::Error> {
        match said {
            Dispatch::Notification(message) => update(message, &self.sink),
            Dispatch::Request(message, responder) => {
                let id = serde_json::to_value(responder.raw_id())?;
                let (method, params) = message.into_parts();
                if method != PERMISSION {
                    debug!("a request this client does not serve");
                    return responder
                        .respond_with_error(agent_client_protocol::Error::method_not_found());
                }
                match protocol::RequestPermissionRequest::deserialize(params) {
                    Ok(request) => {
                        if let Ok(mut asks) = self.asks.lock() {
                            asks.insert(id.to_string(), responder.cast());
                        }
                        let request = Box::new(request);
                        (self.sink)(Incoming::Permission { id, request });
                    }
                    Err(_) => responder
                        .respond_with_error(agent_client_protocol::Error::invalid_params())?,
                }
            }
            Dispatch::Response(result, router) => router.route_with_result(result)?,
        }
        Ok(())
    }
}

/// A session's notification, read as the protocol types it: what the types
/// do not take is skipped.
pub(super) fn update(message: agent_client_protocol::UntypedMessage, sink: &Sink) {
    let (method, params) = message.into_parts();
    match protocol::SessionNotification::deserialize(params) {
        Ok(notification) if method == UPDATE => {
            sink(Incoming::Update(Box::new(notification.update)));
        }
        _ => debug!("a notification this client does not read, skipped"),
    }
}
