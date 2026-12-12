//! What the chat sends, said to the agent as the second version has it.

use std::sync::{Arc, Mutex};

use agent_client_protocol::Error;
use agent_client_protocol::v2::schema;
use serde_json::Value;
use tokio::time::Instant;

use super::opening::{new_session_as_second, opened_as_first, options_as_first};
use super::transcript::Transcript;
use super::updates::{ended, session_update};
use super::{Foreground, Heard, same};
use crate::acp::{Answer, ClientRequest, Incoming, RpcError, Sink, lost_with_the_agent, protocol};

/// The agent's answer to the chat's request `id`, said once.
struct Reply {
    id: u64,
    sink: Sink,
}

impl Reply {
    /// One lost with the agent is not said: the chat hears that it closed.
    fn say(self, result: Result<Answer, Error>) {
        match result {
            Err(lost) if lost_with_the_agent(&lost) => {}
            result => (self.sink)(Incoming::Response {
                id: self.id,
                result: result.map_err(RpcError::from),
            }),
        }
    }

    fn unknown(self) {
        self.say(Err(Error::invalid_params()));
    }
}

pub(super) type ToAgent = agent_client_protocol::v2::ConnectionTo<agent_client_protocol::Agent>;

/// What the chat sends is said to the agent with.
pub(super) struct Speaking<'a> {
    pub(super) connection: &'a ToAgent,
    pub(super) heard: &'a Arc<Mutex<Heard>>,
    pub(super) sink: &'a Sink,
    pub(super) mcp: Option<&'a schema::McpCapabilities>,
}

impl Speaking<'_> {
    fn held(&self) -> std::sync::MutexGuard<'_, Heard> {
        self.heard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Sends the chat's request `id` as the second version has it.
    pub(super) fn request(&self, id: u64, request: ClientRequest) -> Result<(), Error> {
        let reply = Reply {
            id,
            sink: Arc::clone(self.sink),
        };
        match request {
            ClientRequest::NewSessionRequest(request) => self.open(request, reply),
            ClientRequest::PromptRequest(request) => self.prompt(id, &request, reply),
            ClientRequest::SetSessionConfigOptionRequest(request) => {
                self.set_option(request, reply)
            }
            ClientRequest::AuthStatusRequest(_) => self
                .connection
                .send_request(schema::AuthStatusRequest::new())
                .on_receiving_result(async move |result| {
                    reply.say(result.and_then(|status| {
                        same(&status.state)
                            .map(Answer::SignIn)
                            .ok_or_else(Error::internal_error)
                    }));
                    Ok(())
                }),
            ClientRequest::SessionOptionsRequest(request) => {
                let Some(request) = same::<_, schema::SessionOptionsRequest>(&request) else {
                    reply.unknown();
                    return Ok(());
                };
                self.connection
                    .send_request(request)
                    .on_receiving_result(async move |result| {
                        reply.say(result.map(|offers| {
                            Answer::Offers(Box::new(
                                protocol::SessionOptionsResponse::new()
                                    .config_options(options_as_first(offers.config_options)),
                            ))
                        }));
                        Ok(())
                    })
            }
            // The second version has no modes but its options.
            _ => {
                reply.say(Err(Error::method_not_found()));
                Ok(())
            }
        }
    }

    /// Opens a session: what the agent says of it before it answers is held
    /// until its id is known.
    fn open(&self, request: protocol::NewSessionRequest, reply: Reply) -> Result<(), Error> {
        if let Ok(mut heard) = self.heard.lock() {
            heard.cwd = request.cwd.clone();
        }
        let request = match new_session_as_second(request, self.mcp) {
            Ok(request) => request,
            Err(reason) => {
                reply.say(Err(reason));
                return Ok(());
            }
        };
        let kept = Arc::clone(self.heard);
        let output = Arc::clone(self.sink);
        self.held().opening = true;
        self.connection
            .send_request(request)
            .on_receiving_result(async move |result| {
                let early = {
                    let mut held = kept
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    held.opening = false;
                    held.session = result.as_ref().ok().map(|opened| opened.session_id.clone());
                    std::mem::take(&mut held.early)
                };
                for update in early {
                    session_update(update, &output, &kept);
                }
                reply.say(result.map(|opened| Answer::Opened(Box::new(opened_as_first(opened)))));
                Ok(())
            })
    }

    /// Sends a prompt as the foreground turn `id`: its answer only says it
    /// was taken, or that it was not.
    fn prompt(
        &self,
        id: u64,
        request: &protocol::PromptRequest,
        reply: Reply,
    ) -> Result<(), Error> {
        let Some(request) = same::<_, schema::PromptRequest>(request) else {
            reply.unknown();
            return Ok(());
        };
        {
            let mut held = self.held();
            if held.turn.is_some() || held.session.as_ref() != Some(&request.session_id) {
                drop(held);
                reply.unknown();
                return Ok(());
            }
            // A late session-wide idle could otherwise end a newer prompt.
            if held.expired {
                drop(held);
                (self.sink)(Incoming::Response {
                    id,
                    result: Err(RpcError::ours(
                        "a prompt timed out on this connection; start a fresh worker before sending another",
                    )),
                });
                return Ok(());
            }
            // Background updates after idle do not supply a new turn's tool context.
            held.retire_tools();
            held.turn = Some(Foreground {
                id,
                accepted: false,
                active: false,
                idle: None,
                progress: Instant::now(),
                cancelled: None,
                messages: Transcript::default(),
            });
        }
        let kept = Arc::clone(self.heard);
        let output = Arc::clone(self.sink);
        let sending = self.connection.send_request(request);
        self.held().insertion = Some(sending.cancellation_handle());
        sending.on_receiving_result(async move |result| {
            let mut held = kept
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            held.insertion = None;
            if result.is_ok() {
                output(Incoming::Inserted(id));
            }
            let Some(turn) = held.turn.as_mut().filter(|turn| turn.id == id) else {
                return Ok(());
            };
            match result {
                Ok(_) => {
                    turn.accepted = true;
                    turn.progress = Instant::now();
                    if let Some(idle) = turn.idle.take() {
                        ended(idle, &output, &mut held);
                    }
                }
                Err(refusal) => {
                    held.turn.take();
                    held.clear_turn(&output);
                    if refusal.code == agent_client_protocol::ErrorCode::REQUEST_CANCELLED {
                        reply.say(Ok(Answer::NotInserted));
                    } else {
                        reply.say(Err(refusal));
                    }
                }
            }
            Ok(())
        })
    }

    /// Sets a session's option, whose value the second version tags otherwise.
    fn set_option(
        &self,
        request: protocol::SetSessionConfigOptionRequest,
        reply: Reply,
    ) -> Result<(), Error> {
        let value = match request.value {
            protocol::SessionConfigOptionValue::ValueId { value } => {
                let value = schema::SessionConfigValueId::new(value.0);
                schema::SessionConfigOptionValue::Id { value }
            }
            protocol::SessionConfigOptionValue::Boolean { value } => {
                schema::SessionConfigOptionValue::Boolean { value }
            }
            _ => {
                reply.unknown();
                return Ok(());
            }
        };
        let request = schema::SetSessionConfigOptionRequest::new(
            schema::SessionId::new(request.session_id.0),
            schema::SessionConfigId::new(request.config_id.0),
            value,
        );
        self.connection
            .send_request(request)
            .on_receiving_result(async move |result| {
                reply.say(result.map(|set| Answer::Options(options_as_first(set.config_options))));
                Ok(())
            })
    }

    /// Tells the agent to stop its session's turn, and starts the wait for
    /// it to say it has.
    pub(super) fn cancel(&self, cancel: protocol::CancelNotification) -> Result<(), Error> {
        let session = schema::SessionId::new(cancel.session_id.0);
        {
            let mut held = self.held();
            if held.session.as_ref() != Some(&session) {
                return Ok(());
            }
            if let Some(turn) = &mut held.turn {
                turn.cancelled.get_or_insert_with(Instant::now);
            }
        }
        self.connection
            .send_notification(schema::CancelSessionNotification::new(session))
    }

    /// Gives the person's answer to the request it was asked under.
    pub(super) fn answered(&self, id: &Value, answer: &protocol::RequestPermissionResponse) {
        let asked = self.heard.lock().ok().and_then(|mut heard| {
            if let Some(turn) = &mut heard.turn {
                turn.progress = Instant::now();
            }
            heard.asks.remove(id)
        });
        if let (Some(responder), Some(answer)) = (asked, same(answer)) {
            let _ = responder.send(answer);
        }
    }
}
