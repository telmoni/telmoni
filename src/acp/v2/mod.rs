//! The protocol's second version, a preview: an agent that selects it is
//! spoken to in it, and what it says reaches the chat as the first types it.

mod opening;
mod patch;
mod permissions;
mod speaking;
mod tools;
mod transcript;
mod updates;

use futures::channel::oneshot;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v2::schema;
use agent_client_protocol::v2::{Dispatch, InitializeOutcome};
use agent_client_protocol::{Client, ConnectTo, Error, Handled, SelectedInitializeResponse};
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tracing::debug;

use super::{
    Answer, ClientNotification, Incoming, Outgoing, PERMISSION, Sink, UPDATE, protocol,
    send_response,
};

use opening::started_as_first;
pub(crate) use patch::CHANGE_PATHS;
use permissions::{asked, cancelled_permission};
use speaking::Speaking;
use tools::Output;
pub(crate) use tools::TERMINAL_CHANGE;
use transcript::Transcript;
use updates::session_update;

/// How a connection offered the second version ended.
pub(super) enum Ended {
    /// The agent's output ended, or nothing more is to be sent.
    Over,
    /// The agent selected the first version: its answer, and what is still
    /// to be sent it.
    First(
        Box<protocol::InitializeResponse>,
        UnboundedReceiver<Outgoing>,
    ),
}

/// What the connection keeps, still read after a panic elsewhere poisoned its lock.
fn held(heard: &Mutex<Heard>) -> std::sync::MutexGuard<'_, Heard> {
    heard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What the connection keeps between the messages it reads.
#[derive(Default)]
struct Heard {
    usage: schema::UsageUpdate,
    plans: Vec<(schema::PlanId, Vec<protocol::PlanEntry>)>,
    session: Option<schema::SessionId>,
    opening: Option<u64>,
    early: Vec<schema::UpdateSessionNotification>,
    turn: Option<Foreground>,
    insertion: Option<agent_client_protocol::RequestCancellationHandle>,
    expired: bool,
    asks: HashMap<Value, oneshot::Sender<schema::RequestPermissionResponse>>,
    next_permission: u64,
    cwd: PathBuf,
    tools: HashMap<schema::ToolCallId, schema::ToolCallUpdate>,
    command_tools: HashSet<schema::ToolCallId>,
    terminals: HashMap<schema::TerminalId, Output>,
    message_turns: HashMap<schema::MessageId, Option<u64>>,
    thought_turns: HashMap<schema::MessageId, Option<u64>>,
    old_tools: HashSet<schema::ToolCallId>,
    old_terminals: HashSet<schema::TerminalId>,
    limits: Limits,
}

const QUIET_LIMIT: Duration = Duration::from_secs(600);
const CANCEL_LIMIT: Duration = Duration::from_secs(5);

/// How long a foreground turn may go without progress, and how long it has
/// to end once it is cancelled.
#[derive(Clone, Copy)]
pub(super) struct Limits {
    quiet: Duration,
    cancel: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            quiet: QUIET_LIMIT,
            cancel: CANCEL_LIMIT,
        }
    }
}

/// The one prompt a session works on, from its sending until idle or a deadline.
struct Foreground {
    id: u64,
    accepted: bool,
    active: bool,
    idle: Option<schema::IdleStateUpdate>,
    progress: Instant,
    cancelled: Option<Instant>,
    messages: Transcript,
}

impl Heard {
    fn clear_turn(&mut self, sink: &Sink) {
        self.retire_tools();
        for (id, answer) in self.asks.drain() {
            let _ = answer.send(cancelled_permission());
            sink(Incoming::Withdrawn(id));
        }
    }

    fn retire_tools(&mut self) {
        self.old_tools.extend(self.tools.drain().map(|(id, _)| id));
        self.old_tools.extend(self.command_tools.drain());
        self.old_terminals
            .extend(self.terminals.drain().map(|(id, _)| id));
    }

    /// Only an outstanding permission can extend the active turn's deadline.
    fn take_permission(
        &mut self,
        id: &Value,
        now: Instant,
    ) -> Option<oneshot::Sender<schema::RequestPermissionResponse>> {
        let sender = self.asks.remove(id)?;
        if let Some(turn) = &mut self.turn {
            turn.progress = now;
        }
        Some(sender)
    }

    fn foreground_permission(&mut self, request: &schema::RequestPermissionRequest) -> bool {
        if self.session.as_ref() != Some(&request.session_id) {
            return false;
        }
        let tool = match &request.subject {
            Some(schema::RequestPermissionSubject::ToolCall(subject)) => {
                Some(&subject.tool_call.tool_call_id)
            }
            Some(schema::RequestPermissionSubject::Command(subject)) => {
                subject.tool_call_id.as_ref()
            }
            _ => None,
        };
        if self
            .turn
            .as_ref()
            .is_some_and(|turn| turn.cancelled.is_none() && turn.idle.is_none())
        {
            return tool.is_none_or(|id| !self.old_tools.contains(id));
        }
        // A detached task may first name its tool between prompts and retry later.
        self.old_tools.extend(tool.cloned());
        false
    }

    fn expire(&mut self, now: Instant, sink: &Sink) -> bool {
        if self.deadline(now).is_some_and(|at| at <= now)
            && let Some(turn) = self.turn.take()
        {
            if let Some(insertion) = &self.insertion {
                let _ = insertion.cancel();
            }
            self.clear_turn(sink);
            self.expired = true;
            sink(Incoming::Expired(turn.id));
            true
        } else {
            false
        }
    }

    fn deadline(&self, now: Instant) -> Option<Instant> {
        let turn = self.turn.as_ref()?;
        Some(match turn.cancelled {
            Some(at) => at + self.limits.cancel,
            None if self.asks.is_empty() => turn.progress + self.limits.quiet,
            None => now + self.limits.quiet,
        })
    }
}

/// One whose wire form the two versions share, read as the other's type.
fn same<T: Serialize, U: DeserializeOwned>(value: &T) -> Option<U> {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| serde_json::from_value(value).ok())
}

/// Offers the agent the second version under the chat's request `id`, and
/// holds the connection in it if the agent selects it.
pub(super) async fn hold(
    transport: impl ConnectTo<Client> + 'static,
    id: u64,
    mut outgoing: UnboundedReceiver<Outgoing>,
    sink: Sink,
    initialize: Arc<std::sync::OnceLock<agent_client_protocol::RawJsonRpcId>>,
    selected: futures::channel::oneshot::Sender<()>,
    limits: Limits,
) -> Result<Ended, Error> {
    let heard = Arc::new(Mutex::new(Heard {
        limits,
        ..Heard::default()
    }));
    let (said_to, kept) = (Arc::clone(&sink), Arc::clone(&heard));
    Client
        .v2()
        .on_receive_dispatch(
            async move |dispatch: Dispatch, connection| said(dispatch, &connection, &said_to, &kept),
            agent_client_protocol::on_receive_dispatch!(),
        )
        .connect_with(transport, async move |connection| {
            let client = schema::Implementation::new("telmoni", env!("CARGO_PKG_VERSION"));
            let offer = schema::InitializeRequest::new(ProtocolVersion::V2, client);
            let request = connection.send_initialize(offer);
            let _ = initialize.set(request.raw_id().clone());
            let mcp = match request.block_task().await {
                Ok(InitializeOutcome::Initialized(started)) => {
                    let result = Ok(Answer::Started(Box::new(started_as_first(&started))));
                    sink(Incoming::Response { id, result });
                    started.capabilities.session.and_then(|session| session.mcp)
                }
                Ok(InitializeOutcome::LowerVersion(lower)) => {
                    let SelectedInitializeResponse::V1(started) = lower.response else {
                        return Err(Error::invalid_request());
                    };
                    return Ok(Ended::First(started, outgoing));
                }
                Err(error) => {
                    send_response(&sink, id, Err(error));
                    return Ok(Ended::Over);
                }
                // An outcome the SDK has since learnt of is not one to speak in.
                Ok(_) => return Err(Error::invalid_request()),
            };
            let _ = selected.send(());
            let speaking = Speaking {
                connection: &connection,
                heard: &heard,
                sink: &sink,
                mcp: mcp.as_ref(),
            };
            loop {
                let deadline = held(&heard).deadline(Instant::now());
                let message = tokio::select! {
                    message = outgoing.next() => match message {
                        Some(message) => message,
                        None => return Ok(Ended::Over),
                    },
                    () = connection.incoming_closed() => return Ok(Ended::Over),
                    () = async {
                        match deadline {
                            Some(at) => tokio::time::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    } => {
                        let now = Instant::now();
                        let mut held = held(&heard);
                        let cancel = held.turn.as_ref().is_some_and(|turn| turn.cancelled.is_none());
                        if held.expire(now, &sink) && cancel && let Some(session) = &held.session {
                            connection.send_notification(schema::CancelSessionNotification::new(session.clone()))?;
                        }
                        continue;
                    }
                };
                match message {
                    Outgoing::Request(id, request) => speaking.request(id, *request)?,
                    Outgoing::Notify(ClientNotification::CancelNotification(cancel)) => {
                        speaking.cancel(cancel)?;
                    }
                    Outgoing::Notify(_) => {}
                    Outgoing::Answer(id, answer) => speaking.answered(&id, &answer),
                }
            }
        })
        .await
}

/// One thing the agent sent, read as the second version types it: what the
/// types do not take is skipped, or refused if it asks.
fn said(
    dispatch: Dispatch,
    connection: &agent_client_protocol::v2::ConnectionTo<agent_client_protocol::Agent>,
    sink: &Sink,
    heard: &Arc<Mutex<Heard>>,
) -> Result<Handled<Dispatch>, Error> {
    match dispatch {
        Dispatch::Notification(message) => {
            let (method, params) = message.into_parts();
            if method == UPDATE
                && let Ok(said) = schema::UpdateSessionNotification::deserialize(&params)
            {
                session_update(said, sink, heard);
            } else if method == protocol::CLIENT_METHOD_NAMES.auth_status_update
                && let Ok(said) = schema::AuthStatusUpdateNotification::deserialize(&params)
                && let Some(state) = same(&said.state)
            {
                sink(Incoming::SignIn(state));
            } else {
                debug!("a notification this client does not read, skipped");
            }
        }
        Dispatch::Request(message, responder) => {
            let (method, params) = message.into_parts();
            if method != PERMISSION {
                debug!("a request this client does not serve");
                responder.respond_with_error(Error::method_not_found())?;
                return Ok(Handled::Yes);
            }
            asked(params, responder, connection, sink, heard)?;
        }
        Dispatch::Response(result, router) => router.route_with_result(result)?,
    }
    Ok(Handled::Yes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Foreground silence and unacknowledged cancellation expire; a user reading a permission can take longer.
    #[test]
    fn the_second_version_recovers_when_idle_never_arrives() {
        let start = Instant::now();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&seen);
        let sink: Sink = Arc::new(move |event| kept.lock().unwrap().push(event));
        let open = || Foreground {
            id: 7,
            accepted: true,
            active: true,
            idle: None,
            progress: start,
            cancelled: None,
            messages: Transcript::default(),
        };
        let mut held = Heard {
            turn: Some(open()),
            ..Heard::default()
        };
        assert!(
            held.take_permission(&Value::from(8), start + QUIET_LIMIT)
                .is_none()
        );
        assert!(!held.expire(start + QUIET_LIMIT - Duration::from_secs(1), &sink));
        assert!(held.expire(start + QUIET_LIMIT, &sink));
        let mut held = Heard {
            turn: Some(open()),
            ..Heard::default()
        };
        let (answer, mut declined) = oneshot::channel();
        held.asks.insert(Value::from(8), answer);
        assert!(!held.expire(start + QUIET_LIMIT * 2, &sink));
        held.turn.as_mut().unwrap().cancelled = Some(start);
        assert!(held.expire(start + CANCEL_LIMIT, &sink));
        assert_eq!(declined.try_recv().unwrap(), Some(cancelled_permission()));
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            &[
                Incoming::Expired(7),
                Incoming::Withdrawn(Value::from(8)),
                Incoming::Expired(7)
            ]
        );
    }

    /// A full child pipe cannot prevent an already queued cancellation from reaching its deadline.
    #[cfg(unix)]
    #[test]
    fn a_full_pipe_does_not_block_the_second_version_deadline() {
        use crate::acp::{self, Connection};
        use futures::channel::mpsc::unbounded;
        use serde_json::json;
        use std::io::{BufRead, BufReader, Read};
        use std::process::{Command, Stdio};
        use std::sync::mpsc::channel;

        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut wire = BufReader::new(child.stdout.take().unwrap());
        let (send, outgoing) = unbounded();
        let (lines, heard) = unbounded();
        let (sink, events) = channel();
        let connection = Connection {
            stdin: child.stdin.take().unwrap(),
            outgoing,
            heard,
            closed: Arc::default(),
            gone: Arc::default(),
            sink: Arc::new(move |e| {
                let _ = sink.send(e);
            }),
        };
        let limits = Limits {
            quiet: Duration::from_secs(60),
            cancel: Duration::from_millis(30),
        };
        let held = std::thread::spawn(move || connection.hold(limits));
        let ask = |id, request| {
            send.unbounded_send(Outgoing::Request(id, Box::new(request)))
                .unwrap();
        };
        let mut reply = |id, answer| {
            let mut line = String::new();
            wire.read_line(&mut line).unwrap();
            let msg: Value = serde_json::from_str(&line).unwrap();
            lines
                .unbounded_send(json!({"jsonrpc":"2.0","id":msg["id"],"result":answer}).to_string())
                .unwrap();
            assert!(
                matches!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Incoming::Response { id: got, result: Ok(_) } if got==id)
            );
        };
        ask(1, acp::initialize());
        reply(
            1,
            json!({"protocolVersion":2,"info":{"name":"fixture","version":"1"},"capabilities":{"session":{}}}),
        );
        ask(2, acp::new_session(std::path::Path::new("/")));
        reply(2, json!({"sessionId":"s"}));
        ask(3, acp::prompt("s", ["x".repeat(4 * 1024 * 1024).as_str()]));
        // Once bytes reach stdout, leaving the remaining echo unread will fill both pipes.
        wire.read_exact(&mut [0u8; 1]).unwrap();
        send.unbounded_send(Outgoing::Notify(acp::cancel("s")))
            .unwrap();
        let outcome = events.recv_timeout(Duration::from_secs(5));
        drop(wire);
        child.kill().ok();
        child.wait().unwrap();
        drop(send);
        drop(lines);
        held.join().unwrap();
        assert_eq!(outcome.unwrap(), Incoming::Expired(3));
    }

    /// Neither a late idle nor an insertion receipt can make a timed-out connection safe to reuse.
    #[test]
    fn an_expired_connection_refuses_every_later_prompt() {
        check_retirement(true);
        check_retirement(false);
    }

    fn check_retirement(cancel_after_ack: bool) {
        use crate::acp::ClientRequest;
        use futures::channel::mpsc::unbounded;
        use serde_json::json;
        let (to_agent, mut written) = unbounded::<String>();
        let (agent, lines) = unbounded::<String>();
        let writer = futures::sink::unfold(to_agent, |to, line: String| async move {
            to.unbounded_send(line).map_err(std::io::Error::other)?;
            Ok::<_, std::io::Error>(to)
        });
        let transport = agent_client_protocol::Lines::new(Box::pin(writer), lines.map(Ok));
        let (chat, outgoing) = unbounded();
        let (events, mut heard) = unbounded();
        let sink: Sink = Arc::new(move |event| {
            let _ = events.unbounded_send(event);
        });
        let (selected, _wait) = oneshot::channel();
        let limits = Limits {
            quiet: Duration::from_millis(300),
            cancel: Duration::from_millis(20),
        };
        let held = hold(
            transport,
            1,
            outgoing,
            sink,
            Arc::default(),
            selected,
            limits,
        );
        let session = || protocol::SessionId::new("s1");
        let prompt_in = |id, session| {
            let request = protocol::PromptRequest::new(session, vec!["go".into()]);
            let request = Box::new(ClientRequest::PromptRequest(request));
            chat.unbounded_send(Outgoing::Request(id, request)).unwrap();
        };
        let prompt = |id| prompt_in(id, session());
        let say = |message: Value| agent.unbounded_send(message.to_string()).unwrap();
        let update = |fields: Value| {
            say(json!({"jsonrpc":"2.0","method":"session/update",
                "params":{"sessionId":"s1","update":fields}}));
        };
        let running = || update(json!({"sessionUpdate":"state_update","state":"running"}));
        let script = async {
            let mut asked = async |method: &str| {
                let line = written.next().await.unwrap();
                let message: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(message["method"], method, "{line}");
                message["id"].clone()
            };
            let id = asked("initialize").await;
            say(
                json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":2,
                "info":{"name":"fake","version":"2.0"},"capabilities":{"session":{},"auth":{"status":{}}}}}),
            );
            assert!(matches!(
                heard.next().await,
                Some(Incoming::Response {
                    id: 1,
                    result: Ok(Answer::Started(_))
                })
            ));
            let opening = Box::new(ClientRequest::NewSessionRequest(
                protocol::NewSessionRequest::new("/"),
            ));
            chat.unbounded_send(Outgoing::Request(2, opening)).unwrap();
            let id = asked("session/new").await;
            say(json!({"jsonrpc":"2.0","id":id,"result":{"sessionId":"s1"}}));
            assert!(matches!(
                heard.next().await,
                Some(Incoming::Response {
                    id: 2,
                    result: Ok(Answer::Opened(_))
                })
            ));

            // A prompt for a session not opened, or sent during a turn, never reaches the agent.
            let refused = |heard: Option<Incoming>, id| {
                matches!(heard, Some(Incoming::Response { id: got, result: Err(why) })
                    if got == id && why.code == -32602)
            };
            prompt_in(10, protocol::SessionId::new("other"));
            assert!(refused(heard.next().await, 10));

            // A worker refusal does not retire an otherwise healthy connection.
            prompt(4);
            let id = asked("session/prompt").await;
            say(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"busy"}}));
            let busy = heard.next().await;
            assert!(
                matches!(&busy, Some(Incoming::Response { id: 4, result: Err(why) })
                    if why.message == "busy"),
                "{busy:?}"
            );

            prompt(5);
            let id = asked("session/prompt").await;
            prompt(11);
            assert!(refused(heard.next().await, 11));
            say(json!({"jsonrpc":"2.0","id":id,"result":{"messageId":"m1"}}));
            assert_eq!(heard.next().await, Some(Incoming::Inserted(5)));
            running();
            update(json!({"sessionUpdate":"state_update","state":"idle","stopReason":"end_turn"}));
            let ended = heard.next().await;
            assert!(
                matches!(&ended, Some(Incoming::Response { id: 5, result: Ok(Answer::Turn(turn)) })
                    if turn.stop_reason == protocol::StopReason::EndTurn),
                "{ended:?}"
            );

            prompt(6);
            let id = asked("session/prompt").await;
            if cancel_after_ack {
                say(json!({"jsonrpc":"2.0","id":id,"result":{"messageId":"m2"}}));
                assert_eq!(heard.next().await, Some(Incoming::Inserted(6)));
                running();
                let cancel = protocol::CancelNotification::new(session());
                chat.unbounded_send(Outgoing::Notify(ClientNotification::CancelNotification(
                    cancel,
                )))
                .unwrap();
                asked("session/cancel").await;
            }
            assert_eq!(heard.next().await, Some(Incoming::Expired(6)));
            if !cancel_after_ack {
                asked("$/cancel_request").await;
                asked("session/cancel").await;
            }
            let retired = |event: Option<Incoming>, id| {
                matches!(event, Some(Incoming::Response { id: got, result: Err(why) })
                    if got == id && why.message.contains("fresh worker"))
            };
            prompt(8);
            assert!(retired(heard.next().await, 8));
            if !cancel_after_ack {
                say(json!({"jsonrpc":"2.0","id":id,"result":{"messageId":"late"}}));
                assert_eq!(heard.next().await, Some(Incoming::Inserted(6)));
            }
            running();
            update(
                json!({"sessionUpdate":"agent_message_chunk","messageId":"late",
                "content":{"type":"text","text":"old output"}}),
            );
            update(json!({"sessionUpdate":"state_update","state":"idle","background":[]}));
            // An unrelated notification is a barrier past the idle on this pipe.
            say(json!({"jsonrpc":"2.0","method":"auth/status_update",
                "params":{"state":"authenticated"}}));
            assert!(matches!(heard.next().await, Some(Incoming::SignIn(_))));
            prompt(9);
            assert!(retired(heard.next().await, 9));
            chat.close_channel();
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let (ended, ()) = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                futures::join!(held, script)
            })
            .await
            .expect("the connection did not retire or report a rejected prompt")
        });
        assert!(matches!(ended, Ok(Ended::Over)));
        assert!(
            written.try_recv().is_err(),
            "a retired prompt reached the wire"
        );
    }
}
