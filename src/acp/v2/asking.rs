//! A permission request as the first version has it, about its tool call,
//! its command or its title.

use std::sync::{Arc, Mutex};

use agent_client_protocol::v2::schema;
use agent_client_protocol::{Error, Responder, V2};
use futures::channel::oneshot;
use serde::Deserialize;
use serde_json::Value;
use tokio::time::Instant;

use super::speaking::ToAgent;
use super::tools::{call_fields, tool_content, tool_id};
use super::{Heard, same};
use crate::acp::{Incoming, Sink, protocol};

/// The answer to a permission request nobody will answer, as the second version has it.
pub(super) fn cancelled_permission() -> schema::RequestPermissionResponse {
    schema::RequestPermissionResponse::new(schema::CancelledPermissionOutcome::new().into())
}

/// Permission subjects update their tool before the user sees the request.
pub(super) fn asked_as_first(
    request: schema::RequestPermissionRequest,
    key: u64,
    heard: &Mutex<Heard>,
    sink: &Sink,
) -> Option<protocol::RequestPermissionRequest> {
    let options = same(&request.options)?;
    let mut details = vec![request.title];
    details.extend(request.description);
    let anonymous = || protocol::ToolCallId::new(format!("telmoni:permission:{key}"));
    let mut call = match request.subject {
        Some(schema::RequestPermissionSubject::ToolCall(subject)) => {
            let id = subject.tool_call.tool_call_id.clone();
            let (event, call) = {
                let mut heard = heard.lock().ok()?;
                let event = heard.tool(subject.tool_call)?;
                let stored = heard.tools.get(&id)?;
                let mut call = call_fields(stored).meta(stored.meta.value().cloned());
                call.fields.content = Some(tool_content(stored, &heard.terminals, &heard.cwd));
                (event, call)
            };
            sink(Incoming::Update(Box::new(event)));
            if let Some(title) = &call.fields.title
                && !details.contains(title)
            {
                details.push(title.clone());
            }
            call
        }
        Some(schema::RequestPermissionSubject::Command(subject)) => {
            details.push(format!("in {}", subject.cwd.0.display()));
            let id = if let Some(id) = &subject.tool_call_id {
                // A command permission can be the only time the worker names this tool.
                heard.lock().ok()?.command_tools.insert(id.clone());
                tool_id(id)
            } else {
                anonymous()
            };
            let mut fields = protocol::ToolCallUpdateFields::new();
            fields.kind = Some(protocol::ToolKind::Execute);
            fields.raw_input = serde_json::to_value(&subject).ok();
            protocol::ToolCallUpdate::new(id, fields)
        }
        _ => protocol::ToolCallUpdate::new(anonymous(), protocol::ToolCallUpdateFields::new()),
    };
    if let Some(command) = call
        .fields
        .raw_input
        .as_ref()
        .and_then(|input| crate::acp::text(input, "command"))
        .filter(|s| !s.is_empty())
    {
        details.push(format!("$ {command}"));
    }
    details.retain(|part| !part.is_empty());
    call.fields.title = Some(details.join(" · "));
    // An absent v2 command is authoritative too; no v1 cached command should fill it.
    call.fields.raw_input.get_or_insert(Value::Null);
    Some(
        protocol::RequestPermissionRequest::new(
            protocol::SessionId::new(request.session_id.0),
            call,
            options,
        )
        .meta(request.meta),
    )
}

/// Asks the person what the agent asks of the foreground turn, and answers
/// it as they do, or as cancelled once the agent withdraws it.
pub(super) fn asked(
    params: Value,
    responder: Responder<Value, V2>,
    connection: &ToAgent,
    sink: &Sink,
    heard: &Arc<Mutex<Heard>>,
) -> Result<(), Error> {
    let Ok(request) = schema::RequestPermissionRequest::deserialize(params) else {
        return responder.respond_with_error(Error::invalid_params());
    };
    let key = {
        let mut held = heard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let belongs = held.session.as_ref() == Some(&request.session_id)
            && !held.old_permission(&request)
            && held
                .turn
                .as_ref()
                .is_some_and(|turn| turn.cancelled.is_none() && turn.idle.is_none());
        // A reused wire ID must never approve an earlier question.
        belongs.then(|| {
            held.next_permission += 1;
            held.next_permission
        })
    };
    let responder = responder.cast::<schema::RequestPermissionResponse>();
    let Some(key) = key else {
        return responder.respond(cancelled_permission());
    };
    let Some(request) = asked_as_first(request, key, heard, sink) else {
        return responder.respond_with_error(Error::invalid_params());
    };
    let (answer, outcome) = oneshot::channel();
    let id = Value::from(key);
    heard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .asks
        .insert(id.clone(), answer);
    sink(Incoming::Permission {
        id: id.clone(),
        request: Box::new(request),
    });
    let kept = Arc::clone(heard);
    let output = Arc::clone(sink);
    connection.spawn(async move {
        let cancelled = responder.cancellation();
        let reply = tokio::select! {
            biased;
            () = cancelled.cancelled() => None,
            reply = outcome => reply.ok(),
        };
        if cancelled.is_cancelled() {
            let mut held = kept
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if held.take_permission(&id, Instant::now()).is_some() {
                output(Incoming::Withdrawn(id));
            }
            responder.respond(cancelled_permission())
        } else {
            responder.respond(reply.unwrap_or_else(cancelled_permission))
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// Anonymous subjects have separate IDs and carry the permission's metadata to the editor.
    #[test]
    fn second_version_permissions_keep_their_identity_and_metadata() {
        let heard = Mutex::new(Heard::default());
        let sink: Sink = Arc::new(|_| {});
        let request = |key, subject: Value| {
            asked_as_first(
                serde_json::from_value(serde_json::json!({
                    "sessionId":"s","title":"May I?","options":[{"optionId":"yes","name":"Yes","kind":"allow_once"}],"subject":subject,
                    "_meta":{"example.com/reason":"review"}
                }))
                .unwrap(),
                key,
                &heard,
                &sink,
            )
            .unwrap()
        };
        let first = request(1, Value::Null);
        let second = request(
            2,
            serde_json::json!({"type":"command","command":"ls","cwd":"/work"}),
        );
        let named = request(
            3,
            serde_json::json!({"type":"tool_call","toolCall":{
                "toolCallId": first.tool_call.tool_call_id.0.as_ref(),"_meta":{"example.com/file":"README"}
            }}),
        );
        assert_ne!(first.tool_call.tool_call_id, second.tool_call.tool_call_id);
        assert_ne!(first.tool_call.tool_call_id, named.tool_call.tool_call_id);
        assert_eq!(second.meta.unwrap()["example.com/reason"], "review");
        assert_eq!(named.tool_call.meta.unwrap()["example.com/file"], "README");
    }

    /// A tool permission uses the current tool, applies a title/input clear, and keeps the reason.
    #[test]
    fn permission_uses_the_upsert_before_asking() {
        use serde_json::json;
        let heard = Mutex::new(Heard::default());
        let sent = Arc::new(Mutex::new(Vec::new()));
        let events = sent.clone();
        let sink: Sink = Arc::new(move |event| events.lock().unwrap().push(event));
        heard.lock().unwrap().tool(
            serde_json::from_value(json!({
                "toolCallId":"c", "title":"first", "rawInput":{"command":"old"}
            }))
            .unwrap(),
        );
        let prompt = |tool: Value| {
            serde_json::from_value(json!({
                "sessionId":"s", "title":"Confirm", "description":"Review these changes",
                "subject":{"type":"tool_call", "toolCall":tool},
                "options":[{"optionId":"yes","name":"Yes","kind":"allow_once"}]
            }))
            .unwrap()
        };
        let first = asked_as_first(prompt(json!({"toolCallId":"c"})), 1, &heard, &sink).unwrap();
        assert_eq!(
            first.tool_call.fields.title.as_deref(),
            Some("Confirm · Review these changes · first · $ old")
        );
        let next = asked_as_first(
            prompt(json!({"toolCallId":"c","title":"second","rawInput":null})),
            2,
            &heard,
            &sink,
        )
        .unwrap();
        assert_eq!(
            next.tool_call.fields.title.as_deref(),
            Some("Confirm · Review these changes · second")
        );
        assert_eq!(next.tool_call.fields.raw_input, Some(Value::Null));
        assert_eq!(sent.lock().unwrap().len(), 2);
    }
}
