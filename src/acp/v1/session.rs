//! A v1 session delivers prompts, replies and permission decisions in order.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use agent_client_protocol::v1::{Dispatch, Responder, SessionMessage};
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use serde::Deserialize;
use serde_json::Value;
use tracing::debug;

use super::SessionState;
use crate::acp::{Answer, Incoming, PERMISSION, Sink, UPDATE, protocol, send_response};

/// What the connection hands the session to send, in order.
pub(super) enum ToSession {
    Prompt(u64, protocol::PromptRequest, Arc<()>),
    Cancel(protocol::CancelNotification),
    /// The answer to the agent's permission request of that id.
    Answer(Value, protocol::RequestPermissionResponse),
}

/// The agent's session, the SDK's, and where what it says goes.
pub(super) struct Session {
    pub(super) sink: Sink,
    pub(super) asks: HashMap<u64, Responder<protocol::RequestPermissionResponse>>,
    pub(super) next_permission: Arc<AtomicU64>,
    pub(super) state: Arc<Mutex<SessionState>>,
}

impl Session {
    /// Opens the session, says its opening as the response to `id`, then
    /// passes on what the agent says in it and sends it each prompt.
    pub(super) async fn hold(
        mut self,
        id: u64,
        opening: agent_client_protocol::v1::SessionBuilder<agent_client_protocol::Agent>,
        mut prompts: UnboundedReceiver<ToSession>,
    ) -> Result<(), agent_client_protocol::Error> {
        let setup = opening.block_task().start_session().await;
        // A late reply still answers its caller, but only the latest open owns the route.
        let pending = {
            let mut route = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match &mut *route {
                SessionState::Opening { request, updates } if *request == id => {
                    let pending = std::mem::take(updates);
                    *route = setup.as_ref().map_or(SessionState::Idle, |setup| {
                        SessionState::Open(setup.response.session_id.clone())
                    });
                    pending
                }
                _ => Vec::new(),
            }
        };
        let mut session = match setup {
            Ok(setup) => {
                for notice in pending {
                    if notice.session_id == setup.response.session_id {
                        (self.sink)(Incoming::Update(Box::new(notice.update)));
                    }
                }
                send_response(&self.sink, id, Ok(Answer::Opened(Box::new(setup.response))));
                setup.session
            }
            Err(refusal) => {
                prompts.close();
                send_response(&self.sink, id, Err(refusal.clone()));
                while let Ok(message) = prompts.try_recv() {
                    if let ToSession::Prompt(id, ..) = message {
                        send_response(&self.sink, id, Err(refusal.clone()));
                    }
                }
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
                Err(Some(ToSession::Prompt(id, prompt, pending))) => {
                    if &prompt.session_id != session.session_id() {
                        send_response(
                            &self.sink,
                            id,
                            Err(agent_client_protocol::Error::invalid_params()),
                        );
                        continue;
                    }
                    turns.push_back((id, pending));
                    session.send_prompt_blocks(prompt.prompt)?;
                }
                Err(Some(ToSession::Cancel(cancel))) => {
                    if &cancel.session_id == session.session_id() {
                        session.connection().send_notification(cancel)?;
                    }
                }
                Err(Some(ToSession::Answer(id, answer))) => {
                    if let Some(responder) = id.as_u64().and_then(|id| self.asks.remove(&id)) {
                        responder.respond(answer)?;
                    }
                }
                Ok(Ok(SessionMessage::Message(said))) => self.said(said)?,
                Ok(Ok(SessionMessage::PromptResponse(turn))) => {
                    let Some((id, _)) = turns.pop_front() else {
                        continue;
                    };
                    // An idle worker may wait for these answers before taking another prompt.
                    if turns.is_empty() {
                        for (_, responder) in self.asks.drain() {
                            responder.respond(crate::acp::cancelled())?;
                        }
                    }
                    send_response(&self.sink, id, turn.map(Answer::Turn));
                }
                Err(None) | Ok(_) => return Ok(()),
            }
        }
    }

    /// One thing the agent said in the session, read as the protocol types
    /// it: what the types do not take is skipped, or refused if it asks.
    fn said(
        &mut self,
        said: agent_client_protocol::v1::Dispatch,
    ) -> Result<(), agent_client_protocol::Error> {
        match said {
            Dispatch::Notification(message) => {
                if let Some(notice) = notification(message) {
                    (self.sink)(Incoming::Update(Box::new(notice.update)));
                }
            }
            Dispatch::Request(message, responder) => {
                let (method, params) = message.into_parts();
                if method != PERMISSION {
                    debug!("a request this client does not serve");
                    return responder
                        .respond_with_error(agent_client_protocol::Error::method_not_found());
                }
                let cleared = params.get("toolCall").is_some_and(clears_input);
                match protocol::RequestPermissionRequest::deserialize(params) {
                    Ok(mut request) => {
                        if cleared {
                            request.tool_call.fields.raw_input = Some(Value::Null);
                        }
                        // A delayed answer must not match a reused wire ID in a later session.
                        let ticket = self.next_permission.fetch_add(1, Ordering::Relaxed);
                        self.asks.insert(ticket, responder.cast());
                        (self.sink)(Incoming::Permission {
                            id: ticket.into(),
                            request: Box::new(request),
                        });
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

/// The SDK's Option merges an explicit null with an omitted input, which keeps the old command.
fn clears_input(tool: &Value) -> bool {
    tool.get("rawInput").is_some_and(Value::is_null)
}

pub(super) fn notification(
    message: agent_client_protocol::UntypedMessage,
) -> Option<protocol::SessionNotification> {
    let (method, params) = message.into_parts();
    let cleared = params.get("update").is_some_and(clears_input);
    match protocol::SessionNotification::deserialize(params) {
        Ok(mut notification) if method == UPDATE => {
            if cleared {
                match &mut notification.update {
                    protocol::SessionUpdate::ToolCall(call) => call.raw_input = Some(Value::Null),
                    protocol::SessionUpdate::ToolCallUpdate(call) => {
                        call.fields.raw_input = Some(Value::Null);
                    }
                    _ => {}
                }
            }
            Some(notification)
        }
        _ => {
            debug!("a notification this client does not read, skipped");
            None
        }
    }
}
