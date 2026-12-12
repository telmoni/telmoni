//! What the agent says of its session, read as the first version has it.

use std::sync::{Mutex, MutexGuard};

use agent_client_protocol::v2::schema;
use agent_client_protocol::v2::schema::SessionUpdate as Second;
use tokio::time::Instant;
use tracing::debug;

use super::opening::options_as_first;
use super::{Heard, same};
use crate::acp::protocol::SessionUpdate as First;
use crate::acp::{Answer, Incoming, RpcError, Sink, protocol};

/// An update is the chat's once its session is known: one heard while it opens is held.
pub(super) fn session_update(
    said: schema::UpdateSessionNotification,
    sink: &Sink,
    heard: &Mutex<Heard>,
) {
    {
        let mut held = held(heard);
        if held.expired {
            return;
        }
        if held.opening {
            held.early.push(said);
            return;
        }
        if held.session.as_ref() != Some(&said.session_id) {
            return;
        }
    }
    update(said.update, sink, heard);
}

/// What an update of the second version is to the chat, said to it.
pub(super) fn update(update: schema::SessionUpdate, sink: &Sink, heard: &Mutex<Heard>) {
    let mut stored = held(heard);
    if stored.old_update(&update) && stored.turn.is_some() {
        return;
    }
    if progresses(&update)
        && let Some(turn) = &mut stored.turn
    {
        turn.progress = Instant::now();
        // An agent that says only what it thinks and calls is at work too.
        if works(&update) {
            turn.active = true;
        }
    }
    drop(stored);
    let first = match update {
        Second::AgentMessageChunk(chunk) => return message_chunk(&chunk, sink, heard),
        Second::AgentMessage(message) => return message_replaced(message, sink, heard),
        Second::AgentThoughtChunk(chunk) => same(&chunk).map(First::AgentThoughtChunk),
        Second::ToolCallUpdate(call) => heard.lock().ok().and_then(|mut heard| heard.tool(call)),
        Second::ToolCallContentChunk(chunk) => {
            heard.lock().ok().and_then(|mut heard| heard.append(chunk))
        }
        Second::TerminalUpdate(terminal) => {
            if let Some(output) = terminal.output.as_opt_ref()
                && let Ok(mut heard) = heard.lock()
            {
                heard.terminal(
                    terminal.terminal_id,
                    output.map(|output| (output.data.as_str(), false)),
                    sink,
                );
            }
            return;
        }
        Second::TerminalOutputChunk(chunk) => {
            if let Ok(mut heard) = heard.lock() {
                heard.terminal(chunk.terminal_id, Some((&chunk.data, true)), sink);
            }
            return;
        }
        Second::PlanUpdate(plan) => {
            let (id, entries) = match plan.plan {
                schema::PlanUpdateContent::Items(items) => (items.plan_id, same(&items.entries)),
                schema::PlanUpdateContent::Markdown(plan) => (plan.plan_id, None),
                schema::PlanUpdateContent::Other(plan) => (plan.plan_id, None),
                _ => return,
            };
            plans_as_first(heard, id, entries).map(First::Plan)
        }
        Second::PlanRemoved(plan) => plans_as_first(heard, plan.plan_id, None).map(First::Plan),
        Second::UsageUpdate(usage) => return usage_merged(usage, sink, heard),
        Second::ConfigOptionUpdate(said) => Some(First::ConfigOptionUpdate(
            protocol::ConfigOptionUpdate::new(options_as_first(said.config_options)),
        )),
        Second::AvailableCommandsUpdate(said) => Some(First::AvailableCommandsUpdate(
            protocol::AvailableCommandsUpdate::new(
                said.available_commands.iter().filter_map(same).collect(),
            ),
        )),
        Second::StateUpdate(state) => return state_changed(state, sink, heard),
        _ => None,
    };
    match first {
        Some(update) => {
            if matches!(update, First::ToolCall(_) | First::ToolCallUpdate(_))
                && let Some(turn) = &mut held(heard).turn
                && turn.messages.parts.last().is_some_and(Option::is_some)
            {
                turn.messages.parts.push(None);
            }
            sink(Incoming::Update(Box::new(update)));
        }
        None => debug!("an update the chat has no reading for, skipped"),
    }
}

fn held(heard: &Mutex<Heard>) -> MutexGuard<'_, Heard> {
    heard
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether an update is the foreground turn's work, which keeps it from expiring.
fn progresses(update: &schema::SessionUpdate) -> bool {
    matches!(
        update,
        Second::StateUpdate(
            schema::StateUpdate::Running(_) | schema::StateUpdate::RequiresAction(_)
        ) | Second::AgentMessageChunk(_)
            | Second::AgentMessage(_)
            | Second::AgentThoughtChunk(_)
            | Second::ToolCallUpdate(_)
            | Second::ToolCallContentChunk(_)
            | Second::TerminalUpdate(_)
            | Second::TerminalOutputChunk(_)
    )
}

/// Whether an update is a thought or a tool call, which no state need announce.
fn works(update: &schema::SessionUpdate) -> bool {
    matches!(
        update,
        Second::AgentThoughtChunk(_) | Second::ToolCallUpdate(_) | Second::ToolCallContentChunk(_)
    )
}

impl Heard {
    /// Session-wide IDs distinguish detached work even after another prompt has arrived.
    fn old_update(&mut self, update: &Second) -> bool {
        let (owners, id) = match update {
            Second::AgentMessageChunk(chunk) => (&mut self.message_turns, &chunk.message_id),
            Second::AgentMessage(message) => (&mut self.message_turns, &message.message_id),
            Second::AgentThoughtChunk(chunk) => (&mut self.thought_turns, &chunk.message_id),
            Second::AgentThought(thought) => (&mut self.thought_turns, &thought.message_id),
            Second::ToolCallUpdate(call) => return self.old_tools.contains(&call.tool_call_id),
            Second::ToolCallContentChunk(chunk) => {
                return self.old_tools.contains(&chunk.tool_call_id);
            }
            Second::TerminalUpdate(terminal) => {
                return self.old_terminals.contains(&terminal.terminal_id);
            }
            Second::TerminalOutputChunk(chunk) => {
                return self.old_terminals.contains(&chunk.terminal_id);
            }
            _ => return false,
        };
        let turn = self.turn.as_ref().map(|turn| turn.id);
        *owners.entry(id.clone()).or_insert(turn) != turn
    }
}

fn message_chunk(chunk: &schema::ContentChunk, sink: &Sink, heard: &Mutex<Heard>) {
    let Some(chunk) = same::<_, protocol::ContentChunk>(chunk) else {
        return;
    };
    let mut held = held(heard);
    match &mut held.turn {
        Some(turn) => {
            turn.active = true;
            turn.messages.append(chunk, sink);
        }
        // What is said after the turn is drawn as its late tool calls are.
        None => {
            drop(held);
            sink(Incoming::Update(Box::new(First::AgentMessageChunk(chunk))));
        }
    }
}

fn message_replaced(message: schema::AgentMessage, sink: &Sink, heard: &Mutex<Heard>) {
    if let Some(turn) = &mut held(heard).turn {
        if message
            .content
            .value()
            .is_some_and(|parts| !parts.is_empty())
        {
            turn.active = true;
        }
        turn.messages.replace(message, sink);
    }
}

/// Usage arrives in parts: the chat is told the whole once it is known.
fn usage_merged(usage: schema::UsageUpdate, sink: &Sink, heard: &Mutex<Heard>) {
    let Ok(mut heard) = heard.lock() else { return };
    let stored = &mut heard.usage;
    if !usage.used.is_undefined() {
        stored.used = usage.used;
    }
    if !usage.size.is_undefined() {
        stored.size = usage.size;
    }
    if !usage.cost.is_undefined() {
        stored.cost = usage.cost;
    }
    let limit_key = crate::acp::PLAN_LIMIT;
    let prior_limit = stored
        .meta
        .value()
        .is_some_and(|meta| meta.contains_key(limit_key));
    let reported_limit = usage
        .meta
        .value()
        .and_then(|patch| patch.get(limit_key))
        .cloned()
        .or_else(|| (usage.meta.is_null() && prior_limit).then_some(serde_json::Value::Null));
    schema::apply_meta_update(&mut stored.meta, usage.meta);
    let mut meta = stored.meta.value().cloned();
    // Repeating an old plan limit would date it as a fresh measurement in v1.
    if let Some(limit) = reported_limit {
        meta.get_or_insert_with(protocol::Meta::new)
            .insert(limit_key.into(), limit);
    } else if let Some(meta) = &mut meta {
        meta.remove(limit_key);
    }
    let said = match (stored.used.value(), stored.size.value()) {
        (Some(&used), Some(&size)) => Incoming::Update(Box::new(First::UsageUpdate(
            protocol::UsageUpdate::new(used, size)
                .cost(stored.cost.value().and_then(same))
                .meta(meta),
        ))),
        _ => Incoming::IncompleteUsage(meta),
    };
    drop(heard);
    sink(said);
}

/// The foreground turn ends on idle after its work, once its prompt is taken.
fn state_changed(state: schema::StateUpdate, sink: &Sink, heard: &Mutex<Heard>) {
    let mut held = held(heard);
    let background = match &state {
        schema::StateUpdate::Running(state) => &state.background,
        schema::StateUpdate::RequiresAction(state) => &state.background,
        schema::StateUpdate::Idle(state) => &state.background,
        _ => return,
    };
    for work in background.iter().flatten() {
        match work {
            schema::BackgroundWork::ToolCall(call) => {
                held.old_tools.insert(call.tool_call_id.clone());
            }
            schema::BackgroundWork::Terminal(terminal) => {
                held.old_terminals.insert(terminal.terminal_id.clone());
            }
            _ => {}
        }
    }
    let Some(turn) = &mut held.turn else {
        return;
    };
    match state {
        schema::StateUpdate::Running(_) | schema::StateUpdate::RequiresAction(_) => {
            turn.active = true;
            turn.idle = None;
        }
        schema::StateUpdate::Idle(idle) if turn.active && turn.idle.is_none() => {
            if turn.accepted {
                ended(idle, sink, &mut held);
            } else {
                turn.idle = Some(idle);
            }
        }
        _ => {}
    }
}

/// The first version's checklist contains the entries of each live structured plan.
fn plans_as_first(
    heard: &Mutex<Heard>,
    id: schema::PlanId,
    entries: Option<Vec<protocol::PlanEntry>>,
) -> Option<protocol::Plan> {
    let mut heard = heard.lock().ok()?;
    match (
        heard.plans.iter().position(|(known, _)| *known == id),
        entries,
    ) {
        (Some(at), Some(entries)) => heard.plans.get_mut(at)?.1 = entries,
        (None, Some(entries)) => heard.plans.push((id, entries)),
        (Some(at), None) => {
            heard.plans.remove(at);
        }
        (None, None) => return None,
    }
    Some(protocol::Plan::new(
        heard
            .plans
            .iter()
            .flat_map(|(_, entries)| entries.iter().cloned())
            .collect(),
    ))
}

/// An accepted prompt ends after its foreground work becomes idle.
pub(super) fn ended(idle: schema::IdleStateUpdate, sink: &Sink, heard: &mut Heard) {
    let Some(turn) = heard.turn.take() else {
        return;
    };
    heard.clear_turn(sink);
    let reason = match idle.stop_reason {
        None | Some(schema::StopReason::EndTurn) => Ok(protocol::StopReason::EndTurn),
        Some(schema::StopReason::MaxTokens) => Ok(protocol::StopReason::MaxTokens),
        Some(schema::StopReason::MaxTurnRequests) => Ok(protocol::StopReason::MaxTurnRequests),
        Some(schema::StopReason::Refusal) => Ok(protocol::StopReason::Refusal),
        Some(schema::StopReason::Cancelled) => Ok(protocol::StopReason::Cancelled),
        Some(schema::StopReason::Error(failed)) => Err(failed.error.map_or_else(
            || RpcError::ours("the agent's turn failed"),
            |error| RpcError::reported(i32::from(error.code), &error.message),
        )),
        Some(_) => Err(RpcError::ours(
            "the agent's turn ended for a reason this client does not know",
        )),
    };
    let usage = idle.usage.as_deref().and_then(same::<_, protocol::Usage>);
    let result =
        reason.map(|reason| Answer::Turn(protocol::PromptResponse::new(reason).usage(usage)));
    sink(Incoming::Response {
        id: turn.id,
        result,
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;

    #[test]
    fn second_version_usage_merges_changes_and_clears() {
        let heard = Mutex::new(Heard::default());
        let (send, receive) = std::sync::mpsc::channel();
        let sink: Sink = Arc::new(move |event| send.send(event).unwrap());
        let report = |value| {
            let usage = serde_json::from_value(value).unwrap();
            update(schema::SessionUpdate::UsageUpdate(usage), &sink, &heard);
            receive.try_recv().unwrap()
        };
        assert!(matches!(
            report(json!({"used":5})),
            Incoming::IncompleteUsage(None)
        ));
        let context = |event| match event {
            Incoming::Update(update) => match *update {
                protocol::SessionUpdate::UsageUpdate(usage) => usage,
                other => panic!("unexpected update {other:?}"),
            },
            other => panic!("unexpected event {other:?}"),
        };
        let first = context(report(
            json!({"size":20, "cost":{"amount":1.5,"currency":"USD"}, "_meta":{"old":2,"keep":1}}),
        ));
        assert_eq!((first.used, first.size), (5, 20));
        let next = context(report(json!({"used":12, "_meta":{"old":null}})));
        assert_eq!((next.used, next.size), (12, 20));
        assert_eq!(next.cost, first.cost);
        assert_eq!(
            next.meta,
            Some(serde_json::from_value(json!({"keep":1})).unwrap())
        );
        assert!(matches!(
            report(json!({"size":null, "cost":null, "_meta":null})),
            Incoming::IncompleteUsage(None)
        ));
        let last = context(report(json!({"size":30})));
        assert_eq!(
            (last.used, last.size, last.cost, last.meta),
            (12, 30, None, None)
        );
        let key = crate::acp::PLAN_LIMIT;
        let limit = json!({"rateLimitType":"day"});
        let reported = context(report(json!({"_meta":{(key):limit}})));
        assert_eq!(reported.meta.unwrap()[key], limit);
        let untouched = context(report(json!({"used":14})));
        assert!(untouched.meta.is_none_or(|meta| !meta.contains_key(key)));
        let cleared = context(report(json!({"_meta":null})));
        assert_eq!(cleared.meta.unwrap()[key], serde_json::Value::Null);
    }

    #[test]
    fn second_version_plans_replace_and_remove_by_id() {
        let heard = Mutex::new(Heard::default());
        let (send, receive) = std::sync::mpsc::channel();
        let sink: Sink = Arc::new(move |event| send.send(event).unwrap());
        let record = |value| {
            update(serde_json::from_value(value).unwrap(), &sink, &heard);
            receive.try_recv().ok().map(|event| {
                let Incoming::Update(update) = event else {
                    panic!("expected an update")
                };
                let protocol::SessionUpdate::Plan(plan) = *update else {
                    panic!("expected a checklist")
                };
                plan.entries
                    .into_iter()
                    .map(|entry| entry.content)
                    .collect::<Vec<_>>()
            })
        };
        let items = |id, text| {
            json!({"sessionUpdate":"plan_update","plan":{"type":"items","planId":id,
            "entries":[{"content":text,"priority":"medium","status":"pending"}]}})
        };
        assert_eq!(record(items("a", "one")).unwrap(), ["one"]);
        assert_eq!(record(items("b", "two")).unwrap(), ["one", "two"]);
        assert_eq!(record(items("a", "new")).unwrap(), ["new", "two"]);
        assert_eq!(
            record(json!({"sessionUpdate":"plan_removed","planId":"unknown"})),
            None
        );
        assert_eq!(record(json!({"sessionUpdate":"plan_update","plan":{"type":"markdown","planId":"a","content":"changed"}})).unwrap(), ["two"]);
        assert!(
            record(json!({"sessionUpdate":"plan_removed","planId":"b"}))
                .unwrap()
                .is_empty()
        );
    }
}
