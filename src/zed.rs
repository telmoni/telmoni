//! The editor's ACP connection. Each session owns a separate Telmoni chat.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Agent, ByteStreams, Client, Error, JsonRpcResponse};
use anyhow::Result;
use futures::TryStreamExt;
use futures::channel::oneshot;

use crate::acp::{cancelled, protocol};
use crate::chat::Event;

/// Work delivered in the order the editor sent it.
pub enum Command {
    Prompt(
        Vec<protocol::ContentBlock>,
        oneshot::Sender<Result<protocol::PromptResponse>>,
    ),
    SetOption(
        protocol::SetSessionConfigOptionRequest,
        oneshot::Sender<Result<Vec<protocol::SessionConfigOption>>>,
    ),
    Cancel,
}

impl std::fmt::Debug for Command {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Prompt(..) => "Prompt",
            Self::SetOption(..) => "SetOption",
            Self::Cancel => "Cancel",
        })
    }
}

/// What the editor sees while its request is still pending.
pub enum Output {
    Update(protocol::SessionUpdate),
    Withdrawn(u64),
    Permission(
        u64,
        protocol::RequestPermissionRequest,
        Box<dyn FnOnce(protocol::RequestPermissionResponse) + Send>,
    ),
}

/// An editor that disappears while a permission is in flight declines it.
struct PermissionAnswer(Option<Box<dyn FnOnce(protocol::RequestPermissionResponse) + Send>>);

impl PermissionAnswer {
    fn finish(&mut self, response: protocol::RequestPermissionResponse) {
        if let Some(answer) = self.0.take() {
            answer(response);
        }
    }
}

impl Drop for PermissionAnswer {
    fn drop(&mut self) {
        self.finish(cancelled());
    }
}

pub type Notify = Arc<dyn Fn(Output) + Send + Sync>;
type Opened = (
    mpsc::Sender<Event>,
    oneshot::Receiver<Result<Vec<protocol::SessionConfigOption>>>,
);
type Sessions = Arc<Mutex<HashMap<protocol::SessionId, Session>>>;

struct Session {
    commands: mpsc::Sender<Event>,
    busy: Arc<AtomicBool>,
    stopped: Option<oneshot::Receiver<()>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.commands.send(Event::EditorClosed);
    }
}

/// Serves an editor until its input closes, then releases all its chats.
pub async fn serve<R, W, F>(input: R, output: W, open: F) -> Result<()>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
    F: Fn(protocol::NewSessionRequest, Notify) -> Result<Opened> + Send + Sync + 'static,
{
    let transport = ByteStreams::new(futures::io::AllowStdIo::new(output), reader(input)?);
    let sessions = Sessions::default();
    let mut next = 0_u64;
    let new = Arc::clone(&sessions);
    let prompts = Arc::clone(&sessions);
    let options = Arc::clone(&sessions);
    let cancels = Arc::clone(&sessions);
    let closes = Arc::clone(&sessions);
    let result = Agent
        .v1()
        .on_receive_request(
            async |_request: protocol::InitializeRequest, responder, _cx| {
                responder.respond(greeting())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: protocol::NewSessionRequest, responder, cx| {
                opened(&new, &mut next, request, responder, &cx, &open)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: protocol::PromptRequest, responder, cx| {
                if !readable(&request.prompt) {
                    return responder.respond_with_error(
                        Error::invalid_params()
                            .data("Use text or a resource link in this thread.".to_owned()),
                    );
                }
                call(
                    &prompts,
                    &request.session_id,
                    responder,
                    &cx,
                    |reply| Command::Prompt(request.prompt, reply),
                    |answer| answer,
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: protocol::SetSessionConfigOptionRequest, responder, cx| {
                call(
                    &options,
                    &request.session_id.clone(),
                    responder,
                    &cx,
                    |reply| Command::SetOption(request, reply),
                    protocol::SetSessionConfigOptionResponse::new,
                )
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_notification(
            async move |cancel: protocol::CancelNotification, _cx| {
                cancel_turn(&cancels, &cancel.session_id);
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: protocol::CloseSessionRequest, responder, cx| {
                closed(&closes, request, responder, &cx)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_to(transport)
        .await;
    sessions.lock().unwrap_or_else(|p| p.into_inner()).clear();
    result.map_err(Into::into)
}

/// What an editor is told this agent is and can do.
fn greeting() -> protocol::InitializeResponse {
    let lifecycle =
        protocol::SessionCapabilities::new().close(protocol::SessionCloseCapabilities::new());
    let info = protocol::Implementation::new("telmoni", env!("CARGO_PKG_VERSION"))
        .title("Telmoni".to_owned());
    protocol::InitializeResponse::new(ProtocolVersion::V1)
        .agent_info(info)
        .agent_capabilities(protocol::AgentCapabilities::new().session_capabilities(lifecycle))
}

/// Whether a session can be opened as asked: in one absolute folder, with
/// stdio MCP servers alone.
fn served(request: &protocol::NewSessionRequest) -> bool {
    request.cwd.is_absolute()
        && request.additional_directories.is_empty()
        && request.system_prompt.is_none()
        && request.config_options.is_empty()
        && request
            .mcp_servers
            .iter()
            .all(|server| matches!(server, protocol::McpServer::Stdio(_)))
}

/// Opens an editor chat and answers once its worker is ready.
fn opened<F>(
    sessions: &Sessions,
    next: &mut u64,
    request: protocol::NewSessionRequest,
    responder: Responder<protocol::NewSessionResponse>,
    cx: &ConnectionTo<Client>,
    open: &F,
) -> Result<(), Error>
where
    F: Fn(protocol::NewSessionRequest, Notify) -> Result<Opened>,
{
    if !served(&request) {
        return responder.respond_with_error(
            Error::invalid_params()
                .data("Use one absolute working directory and stdio MCP servers.".to_owned()),
        );
    }
    *next += 1;
    let id = protocol::SessionId::new(format!("telmoni-{}-{next}", std::process::id()));
    let (finished, stopped) = oneshot::channel();
    let notify = notifications(cx.clone(), id.clone(), finished);
    let (commands, ready) = match open(request, notify) {
        Ok(opened) => opened,
        Err(error) => return responder.respond_with_error(Error::from(error)),
    };
    let busy = Arc::new(AtomicBool::new(true));
    let session = Session {
        commands,
        busy: Arc::clone(&busy),
        stopped: Some(stopped),
    };
    sessions
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(id.clone(), session);
    let sessions = Arc::clone(sessions);
    cx.spawn(async move {
        let result = ready
            .await
            .map_err(Error::into_internal_error)
            .and_then(|result| result.map_err(Error::from));
        if result.is_err() {
            sessions
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id);
        }
        busy.store(false, Ordering::SeqCst);
        responder.respond_with_result(
            result.map(|options| protocol::NewSessionResponse::new(id).config_options(options)),
        )
    })
}

/// Whether a prompt is text and resource links alone, which a chat can take.
fn readable(prompt: &[protocol::ContentBlock]) -> bool {
    prompt.iter().all(|block| {
        matches!(
            block,
            protocol::ContentBlock::Text(_) | protocol::ContentBlock::ResourceLink(_)
        )
    })
}

/// Tells the chat `id` its turn is cancelled.
fn cancel_turn(sessions: &Sessions, id: &protocol::SessionId) {
    if let Some(session) = sessions.lock().unwrap_or_else(|p| p.into_inner()).get(id) {
        let _ = session.commands.send(Event::Editor(Command::Cancel));
    }
}

/// Closes a chat, and answers once it has stopped.
fn closed(
    sessions: &Sessions,
    request: protocol::CloseSessionRequest,
    responder: Responder<protocol::CloseSessionResponse>,
    cx: &ConnectionTo<Client>,
) -> Result<(), Error> {
    let session = sessions
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&request.session_id);
    let Some(mut session) = session else {
        return responder
            .respond_with_error(protocol::Error::session_not_found(request.session_id).into());
    };
    let stopped = session.stopped.take();
    drop(session);
    cx.spawn(async move {
        if let Some(stopped) = stopped {
            let _ = stopped.await;
        }
        responder.respond(protocol::CloseSessionResponse::default())
    })
}

/// A pending turn leaves the SDK free to dispatch cancellations and permission answers.
fn call<T: Send + 'static, U: JsonRpcResponse>(
    sessions: &Sessions,
    id: &protocol::SessionId,
    responder: Responder<U>,
    cx: &ConnectionTo<Client>,
    command: impl FnOnce(oneshot::Sender<Result<T>>) -> Command,
    response: impl FnOnce(T) -> U + Send + 'static,
) -> Result<(), Error> {
    let mut live = sessions.lock().unwrap_or_else(|p| p.into_inner());
    let Some(session) = live.get(id) else {
        return responder.respond_with_error(protocol::Error::session_not_found(id.clone()).into());
    };
    let busy = Arc::clone(&session.busy);
    if busy.swap(true, Ordering::SeqCst) {
        return responder.respond_with_error(
            Error::invalid_request()
                .data("Wait for the pending turn or selection to finish.".to_owned()),
        );
    }
    let (reply, answer) = oneshot::channel();
    if session
        .commands
        .send(Event::Editor(command(reply)))
        .is_err()
    {
        live.remove(id);
        return responder.respond_with_error(protocol::Error::session_not_found(id.clone()).into());
    }
    drop(live);
    let sessions = Arc::clone(sessions);
    let id = id.clone();
    cx.spawn(async move {
        let result = answer
            .await
            .map_err(|_| {
                sessions
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&id);
                Error::from(protocol::Error::session_not_found(id))
            })
            .and_then(|result| result.map_err(Error::from))
            .map(response);
        busy.store(false, Ordering::SeqCst);
        responder.respond_with_result(result)
    })
}

fn notifications(
    cx: ConnectionTo<Client>,
    id: protocol::SessionId,
    finished: oneshot::Sender<()>,
) -> Notify {
    let requests = Arc::new(Mutex::new(HashMap::new()));
    Arc::new(move |output| {
        if finished.is_canceled() {
            if let Output::Permission(_, _, answer) = output {
                answer(cancelled());
            }
            return;
        }
        match output {
            Output::Update(update) => {
                let _ =
                    cx.send_notification(protocol::SessionNotification::new(id.clone(), update));
            }
            Output::Permission(key, mut request, answer) => {
                request.session_id = id.clone();
                let mut pending = PermissionAnswer(Some(answer));
                let sent = cx.send_request(request);
                requests
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(key, sent.cancellation_handle());
                let answered = Arc::clone(&requests);
                if sent
                    .on_receiving_result(async move |result| {
                        answered
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .remove(&key);
                        pending.finish(result.unwrap_or_else(|_| cancelled()));
                        Ok(())
                    })
                    .is_err()
                {
                    requests
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&key);
                }
            }
            Output::Withdrawn(key) => {
                if let Some(request) = requests
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&key)
                {
                    let _ = request.cancel();
                }
            }
        }
    })
}

/// A blocking stdin read must leave the SDK free to deliver agent output.
fn reader(mut input: impl Read + Send + 'static) -> io::Result<impl futures::AsyncRead> {
    let (sender, receiver) = tokio::sync::mpsc::channel(2);
    std::thread::Builder::new().spawn(move || {
        loop {
            let mut chunk = vec![0; 8192];
            let item = match input.read(&mut chunk) {
                Ok(0) => break,
                Ok(len) => {
                    chunk.truncate(len);
                    Ok(chunk)
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    let _ = sender.blocking_send(Err(error));
                    break;
                }
            };
            if sender.blocking_send(item).is_err() {
                break;
            }
        }
    })?;
    Ok(
        futures::stream::unfold(receiver, |mut receiver| async move {
            receiver.recv().await.map(|chunk| (chunk, receiver))
        })
        .into_async_read(),
    )
}
