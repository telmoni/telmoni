//! A thread in an ACP editor uses the same local seats, record and handover as a terminal chat.

use super::{Chat, Event, Gone, Place, Screen, Seen, Stage, Stopped, Target, Turn, memories};
use crate::acp::{self, Agent, Incoming, Offer, RpcError, protocol as p};
use crate::acp_editor::{Command, Notify, Output};
use crate::transport::printable;
use anyhow::{Context, Result, anyhow, bail, ensure};
use futures::channel::oneshot;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};

type Options = Vec<p::SessionConfigOption>;
type Reply<T> = oneshot::Sender<Result<T>>;

struct Preview {
    context: Option<String>,
    through: usize,
    opening: Option<memories::Block>,
}

struct Selection {
    key: u64,
    target: Target,
    preview: Preview,
    reply: Reply<Options>,
}

struct Active {
    turn: Turn,
    reply: Reply<p::PromptResponse>,
    permissions: HashMap<u64, serde_json::Value>,
}

struct Editor<'a> {
    chat: Chat<'a>,
    output: Notify,
    input: Sender<Event>,
    next_permission: u64,
    selection: Option<Selection>,
    approved: Option<Preview>,
    active: Option<Active>,
}

/// Runs on the thread that owns the local agent processes for one editor session.
pub fn run(
    first: Agent,
    events: &Receiver<Event>,
    place: Place<'_>,
    ready: Reply<Options>,
    output: Notify,
    input: Sender<Event>,
    request: p::NewSessionRequest,
) -> Result<()> {
    let (mut chat, unrecorded) = Chat::new(place, events);
    chat.mcp_servers = request.mcp_servers;
    let started = chat
        .open(first, 0, chat.place.first.to_owned())
        .and_then(|seat| {
            chat.seats.push(seat);
            chat.looked = Some((chat.place.others)());
            catalog(&chat)
        });
    let failed = started.is_err();
    if ready.send(started).is_err() || failed {
        return Ok(());
    }
    let mut editor = Editor {
        chat,
        input,
        output,
        next_permission: 0,
        selection: None,
        approved: None,
        active: None,
    };
    if let Some(reason) = unrecorded {
        editor.note(format!("(this chat is not recorded: {reason})\n"));
    }
    let mut sink = std::io::sink();
    let mut screen = Screen::new(&mut sink, None);
    loop {
        let Some(event) = editor
            .chat
            .deferred_updates
            .pop_front()
            .or_else(|| events.recv().ok())
        else {
            return Ok(());
        };
        match event {
            Event::EditorClosed => {
                let _ = editor.cancel();
                if let Some(active) = editor.active.take() {
                    editor.chat.agent(active.turn.slot)?.stop();
                    editor.finish(
                        &mut screen,
                        active,
                        Ok(p::PromptResponse::new(p::StopReason::Cancelled)),
                        false,
                    )?;
                }
                return Ok(());
            }
            Event::Editor(Command::Cancel) => editor.cancel()?,
            Event::Editor(command) if editor.selection.is_some() || editor.active.is_some() => {
                busy(command);
            }
            Event::Editor(Command::Prompt(blocks, reply)) => {
                match editor.begin(&mut screen, blocks) {
                    Ok(turn) => {
                        editor.note(format!("[{}]\n\n", editor.chat.working()));
                        editor.active = Some(Active {
                            turn,
                            reply,
                            permissions: HashMap::new(),
                        });
                    }
                    Err(why) => {
                        let _ = reply.send(Err(why));
                    }
                }
            }
            Event::Editor(Command::SetOption(request, reply)) => {
                editor.select(&mut screen, &request, reply)?;
            }
            Event::EditorPermission(key, answer) => editor.answered(&mut screen, key, answer)?,
            Event::Agent(slot, incoming) => editor.agent_event(&mut screen, slot, incoming)?,
            _ => {}
        }
        if let Some(reason) = editor.chat.record.unwritten.take() {
            editor.note(format!(
                "(the chat record could not be written: {reason})\n"
            ));
        }
    }
}

pub(super) fn busy(command: Command) {
    match command {
        Command::Prompt(_, reply) => {
            let _ = reply.send(Err(anyhow!("the editor session is busy")));
        }
        Command::SetOption(_, reply) => {
            let _ = reply.send(Err(anyhow!("the editor session is busy")));
        }
        Command::Cancel => {}
    }
}

fn choices(chat: &Chat<'_>) -> Vec<(String, String, Target)> {
    let mut choices = Vec::new();
    let mut group = |id: &str, name: &str, offer: Option<&Offer>| {
        let mut add = |model: Option<&str>, label: &str| {
            let value = model.map_or_else(|| id.to_owned(), |model| format!("{id}/{model}"));
            let label = model.map_or_else(
                || name.to_owned(),
                |_| format!("{name} · {}", printable(label)),
            );
            choices.push((
                value,
                label,
                Target {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    model: model.map(str::to_owned),
                },
            ));
        };
        if let Some(offer) = offer {
            for choice in &offer.choices {
                add(Some(&choice.id), &choice.name);
            }
            if !offer.choices.iter().any(|one| one.id == offer.current) {
                add(Some(&offer.current), offer.current_name());
            }
        } else {
            add(None, name);
        }
    };
    for seat in chat.seats.iter().filter(|seat| !seat.stopped) {
        group(
            &seat.id,
            &seat.title,
            seat.models.as_ref().map(|(_, offer)| offer),
        );
    }
    for other in chat
        .looked
        .iter()
        .flatten()
        .filter(|other| chat.slot_of(&other.id).is_none())
    {
        if let Ok(said) = &other.said
            && said.sign_in != acp::SignIn::SignedOut
        {
            group(&other.id, &printable(&other.name), said.models.as_ref());
        }
    }
    choices
}

fn catalog(chat: &Chat<'_>) -> Result<Options> {
    let seat = chat.seat(chat.current)?;
    let mut value = seat.models.as_ref().map_or_else(
        || seat.id.clone(),
        |(_, offer)| format!("{}/{}", seat.id, offer.current),
    );
    let mut options: Vec<_> = choices(chat)
        .into_iter()
        .map(|(value, label, _)| p::SessionConfigSelectOption::new(value, label))
        .collect();
    if seat.stopped {
        value = ":stopped".to_owned();
        options.insert(
            0,
            p::SessionConfigSelectOption::new(value.clone(), "Select an agent to continue"),
        );
    }
    Ok(vec![
        p::SessionConfigOption::select("model", "Model", value, options)
            .category(p::SessionConfigOptionCategory::Model),
    ])
}

impl Editor<'_> {
    fn note(&self, message: String) {
        (self.output)(Output::Update(p::SessionUpdate::AgentMessageChunk(
            p::ContentChunk::new(message.into()),
        )));
    }

    fn report_models(&self) -> Result<()> {
        let update = p::ConfigOptionUpdate::new(catalog(&self.chat)?);
        (self.output)(Output::Update(p::SessionUpdate::ConfigOptionUpdate(update)));
        Ok(())
    }

    fn ask(&mut self, request: p::RequestPermissionRequest) -> u64 {
        self.next_permission += 1;
        let key = self.next_permission;
        let input = self.input.clone();
        (self.output)(Output::Permission(
            key,
            request,
            Box::new(move |answer| {
                let _ = input.send(Event::EditorPermission(key, answer));
            }),
        ));
        key
    }

    fn select(
        &mut self,
        screen: &mut Screen<'_, '_>,
        request: &p::SetSessionConfigOptionRequest,
        reply: Reply<Options>,
    ) -> Result<()> {
        let target = match &request.value {
            p::SessionConfigOptionValue::ValueId { value }
                if request.config_id.0.as_ref() == "model" =>
            {
                choices(&self.chat)
                    .into_iter()
                    .find(|(id, _, _)| id == value.0.as_ref())
                    .map(|(_, label, target)| (label, target))
            }
            _ => None,
        };
        let Some((label, target)) = target else {
            let _ = reply.send(Err(anyhow!("unknown agent or model")));
            return Ok(());
        };
        if self.chat.slot_of(&target.id) == Some(self.chat.current) {
            let result = self.activate(screen, &target);
            let _ = reply.send(result);
            return Ok(());
        }

        self.chat.look(screen)?;
        let seat = self
            .chat
            .slot_of(&target.id)
            .and_then(|slot| self.chat.seat(slot).ok());
        let opened = seat.is_some_and(|seat| seat.opened);
        let unseen = Seen::default();
        let seen = seat.map_or(&unseen, |seat| &seat.seen);
        let context = self.chat.hand_over_to(seen, &target.name, opened);
        let opening = if opened {
            None
        } else {
            self.chat.opening(screen)?
        };
        let mut content: Vec<_> = opening
            .iter()
            .map(|block| p::ToolCallContent::from(block.text.clone()))
            .collect();
        if let Some(text) = &context {
            content.push(p::ToolCallContent::from(text.clone()));
        }
        if content.is_empty() {
            content.push(p::ToolCallContent::from(
                "The agent has no missed context to receive.",
            ));
        }
        let fields = p::ToolCallUpdateFields::new()
            .title(format!("Switch to {label}?"))
            .content(content);
        let tool = p::ToolCallUpdate::new(format!("handover-{}", self.next_permission + 1), fields);
        let request = p::RequestPermissionRequest::new(
            request.session_id.clone(),
            tool,
            vec![
                p::PermissionOption::new(
                    "allow",
                    "Switch agent",
                    p::PermissionOptionKind::AllowOnce,
                ),
                p::PermissionOption::new(
                    "decline",
                    if self.chat.seat(self.chat.current)?.stopped {
                        "Keep thread idle"
                    } else {
                        "Keep current agent"
                    },
                    p::PermissionOptionKind::RejectOnce,
                ),
            ],
        );
        let key = self.ask(request);
        let preview = Preview {
            context,
            opening,
            through: self.chat.record.entries.len(),
        };
        self.selection = Some(Selection {
            key,
            target,
            preview,
            reply,
        });
        Ok(())
    }

    fn activate(&mut self, screen: &mut Screen<'_, '_>, target: &Target) -> Result<Options> {
        let slot = match self.chat.slot_of(&target.id) {
            Some(slot) => slot,
            None => self.chat.start_seat(target).map_err(|why| {
                anyhow!(
                    "{} could not be started: {}; {} stays selected",
                    target.name,
                    crate::transport::printable_error(&why),
                    self.chat.working()
                )
            })?,
        };
        if let Some(model) = &target.model
            && !self.chat.seat(slot)?.on(model)
        {
            if let Err(why) = self.chat.set_idle_model(screen, slot, model) {
                if why.is::<Gone>() {
                    self.stopped(screen, slot)?;
                    bail!(
                        "{} stopped before it could select the requested model",
                        target.name
                    );
                }
                return Err(why);
            }
            ensure!(
                self.chat.seat(slot)?.on(model),
                "{} did not select the requested model",
                target.name
            );
        }
        self.chat.select(slot);
        self.chat.discard_stopped();
        catalog(&self.chat)
    }

    fn answered(
        &mut self,
        screen: &mut Screen<'_, '_>,
        key: u64,
        answer: p::RequestPermissionResponse,
    ) -> Result<()> {
        if let Some(selection) = self.selection.take_if(|one| one.key == key) {
            let approved = matches!(&answer.outcome, p::RequestPermissionOutcome::Selected(picked) if picked.option_id.0.as_ref() == "allow");
            let result = if approved {
                self.activate(screen, &selection.target).inspect(|_| {
                    self.approved = Some(selection.preview);
                    self.note(format!("(now {})\n", self.chat.working()));
                })
            } else {
                catalog(&self.chat)
            };
            self.selection_ended(key, approved && result.is_ok());
            let _ = selection.reply.send(result);
        } else if let Some(active) = &mut self.active
            && let Some(id) = active.permissions.remove(&key)
        {
            let slot = active.turn.slot;
            if self.chat.agent(slot)?.respond(&id, answer).is_err() {
                let _ = self.input.send(Event::Agent(slot, Incoming::Closed));
            }
        }
        Ok(())
    }

    fn begin(&mut self, screen: &mut Screen<'_, '_>, blocks: Vec<p::ContentBlock>) -> Result<Turn> {
        let slot = self.chat.current;
        ensure!(
            !self.chat.seat(slot)?.stopped,
            "the working agent stopped; select an agent to continue"
        );
        let mut texts = Vec::new();
        for block in &blocks {
            match block {
                p::ContentBlock::Text(text) => texts.push(text.text.clone()),
                p::ContentBlock::ResourceLink(link) => {
                    texts.push(format!("{} ({})", link.name, link.uri));
                }
                _ => bail!("the editor session accepts text and resource links"),
            }
        }
        let message = texts.join("\n");
        self.chat.look(screen)?;
        let approved = self.approved.take();
        let switched = approved.is_some();
        let (context, through, opening) = match approved {
            Some(preview) => (
                preview.context,
                preview.through,
                memories::Opening::Shown(preview.opening),
            ),
            None => (
                self.chat.hand_over(self.chat.seat(slot)?),
                self.chat.record.entries.len(),
                memories::Opening::Unshown,
            ),
        };
        let handoff = switched || context.is_some();
        let result = (|| {
            if handoff {
                self.chat
                    .prepare(slot, &message, context.as_deref(), false)?;
                if switched {
                    self.chat.record.mark(Stage::Approved)?;
                    self.chat
                        .record
                        .write(serde_json::json!({"approved": self.chat.seat(slot)?.id}));
                }
            }
            self.chat
                .prompt(
                    screen,
                    slot,
                    &message,
                    Some(blocks),
                    context.as_deref(),
                    handoff,
                    through,
                    opening,
                )?
                .context("the handover could not be sent")
        })();
        if result.as_ref().is_err_and(|why| why.is::<Stopped>()) {
            self.stopped(screen, slot)?;
        } else if switched && result.is_err() {
            if let Some(previous) = self.chat.before.take() {
                self.chat.current = previous;
            }
            self.report_models()?;
        }
        result
    }

    fn selection_ended(&self, key: u64, switched: bool) {
        let status = if switched {
            p::ToolCallStatus::Completed
        } else {
            p::ToolCallStatus::Failed
        };
        let fields = p::ToolCallUpdateFields::new().status(status);
        let update = p::ToolCallUpdate::new(format!("handover-{key}"), fields);
        (self.output)(Output::Update(p::SessionUpdate::ToolCallUpdate(update)));
    }

    fn cancel(&mut self) -> Result<()> {
        if let Some(selection) = self.selection.take() {
            self.selection_ended(selection.key, false);
            let _ = selection.reply.send(catalog(&self.chat));
        }
        if let Some(active) = &mut self.active
            && !active.turn.cancelling
        {
            let slot = active.turn.slot;
            if self.chat.cancel(&mut active.turn).is_err() {
                let _ = self.input.send(Event::Agent(slot, Incoming::Closed));
            }
            let agent = self.chat.agent(slot)?;
            for (key, id) in active.permissions.drain() {
                (self.output)(Output::Withdrawn(key));
                let _ = agent.respond(&id, acp::cancelled());
            }
        }
        Ok(())
    }

    fn agent_event(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        incoming: Incoming,
    ) -> Result<()> {
        if !matches!(incoming, Incoming::Inserted(_))
            && !self.chat.seat(slot).is_ok_and(|seat| !seat.stopped)
        {
            return Ok(());
        }
        match incoming {
            Incoming::Update(update) => self.update(slot, *update)?,
            Incoming::Revised(chunks) => {
                if let Some(active) = self.active.as_mut().filter(|a| a.turn.slot == slot) {
                    active.turn.said = super::screen::revised_text(&chunks);
                    self.note("\n(the agent revised its answer)\n".to_owned());
                    for chunk in chunks {
                        (self.output)(Output::Update(p::SessionUpdate::AgentMessageChunk(chunk)));
                    }
                }
            }
            Incoming::Withdrawn(id) => {
                if let Some(active) = self.active.as_mut().filter(|a| a.turn.slot == slot)
                    && let Some(key) = active
                        .permissions
                        .iter()
                        .find_map(|(key, value)| (*value == id).then_some(*key))
                {
                    active.permissions.remove(&key);
                    (self.output)(Output::Withdrawn(key));
                }
            }
            Incoming::Permission { id, mut request } => {
                if self
                    .active
                    .as_ref()
                    .is_some_and(|a| a.turn.slot == slot && !a.turn.cancelling)
                    && !request.options.is_empty()
                {
                    namespace(slot, &mut request.tool_call.tool_call_id);
                    let key = self.ask(*request);
                    if let Some(active) = &mut self.active {
                        active.permissions.insert(key, id);
                    }
                } else if let Ok(agent) = self.chat.agent(slot) {
                    let _ = agent.respond(&id, acp::cancelled());
                }
            }
            Incoming::Inserted(id) => {
                if self
                    .chat
                    .inserted(self.active.as_ref().map(|a| &a.turn), slot, id)
                    .is_err()
                {
                    self.note("(the handover receipt could not be saved)\n".to_owned());
                }
            }
            Incoming::Expired(id) => {
                if let Some(active) = self
                    .active
                    .take_if(|a| a.turn.slot == slot && a.turn.request == id)
                {
                    self.chat.gave_up(&active.turn);
                    self.finish(screen, active, Err(acp::RpcError::stalled()), false)?;
                    if self.chat.current == slot {
                        self.note("(the worker stopped; select an agent to continue)\n".to_owned());
                        self.report_models()?;
                    }
                }
            }
            Incoming::Response { id, result } => {
                if let Some(mut active) = self
                    .active
                    .take_if(|a| a.turn.slot == slot && a.turn.request == id)
                {
                    active.turn.not_inserted = matches!(result, Ok(acp::Answer::NotInserted));
                    self.finish(screen, active, acp::turn(result), true)?;
                }
            }
            Incoming::Closed => self.stopped(screen, slot)?,
            // The editor's protocol requires both context counters.
            Incoming::SignIn(_) | Incoming::IncompleteUsage(_) => {}
        }
        Ok(())
    }

    fn stopped(&mut self, screen: &mut Screen<'_, '_>, slot: usize) -> Result<()> {
        let Some(id) = self.chat.stop_seat(slot) else {
            return Ok(());
        };
        if let Some(selection) = self.selection.take_if(|one| one.target.id == id) {
            self.selection_ended(selection.key, false);
            let _ = selection.reply.send(Err(anyhow!(
                "the target agent stopped; select it again for a fresh handover"
            )));
        }
        if let Some(active) = self.active.take_if(|a| a.turn.slot == slot) {
            self.finish(
                screen,
                active,
                Err(RpcError {
                    code: 0,
                    message: "the agent stopped".to_owned(),
                }),
                false,
            )?;
        }
        if slot == self.chat.current {
            self.approved = None;
            if let Some(before) = self.chat.before.take()
                && self.chat.seat(before).is_ok_and(|seat| !seat.stopped)
            {
                self.chat.current = before;
                self.note(format!(
                    "(the selected agent stopped; back to {})\n",
                    self.chat.working()
                ));
            } else {
                self.note(format!(
                    "({} stopped; select an agent to continue)\n",
                    self.chat.working()
                ));
            }
        }
        self.chat.discard_stopped();
        self.report_models()
    }

    fn finish(
        &mut self,
        screen: &mut Screen<'_, '_>,
        active: Active,
        result: super::Ended,
        replied: bool,
    ) -> Result<()> {
        let slot = active.turn.slot;
        if let Ok(agent) = self.chat.agent(slot) {
            for (key, id) in active.permissions {
                (self.output)(Output::Withdrawn(key));
                let _ = agent.respond(&id, acp::cancelled());
            }
        }
        let delivered = result.is_ok() && !active.turn.not_inserted;
        if active.turn.handoff && replied && self.chat.record.finish_handoff(delivered).is_err() {
            self.note("(the handover result could not be saved)\n".to_owned());
        }
        let after = self.chat.snapshot(screen)?;
        self.chat.ended(&active.turn, &result, after.as_deref());
        if let Some(notice) = self.chat.back_after(delivered) {
            if self.chat.seat(self.chat.current)?.stopped {
                self.note(
                    "(the previous agent also stopped; select an agent to continue)\n".to_owned(),
                );
            } else {
                self.note(format!("{notice}\n"));
            }
            self.report_models()?;
        }
        self.chat.discard_stopped();
        let _ = active
            .reply
            .send(result.map_err(|error| anyhow!("{}", printable(&error.message))));
        Ok(())
    }

    fn update(&mut self, slot: usize, mut update: p::SessionUpdate) -> Result<()> {
        match &mut update {
            p::SessionUpdate::ConfigOptionUpdate(options) => {
                if let Ok(seat) = self.chat.seat_mut(slot) {
                    seat.models = acp::models(&options.config_options);
                    self.report_models()?;
                }
                return Ok(());
            }
            p::SessionUpdate::CurrentModeUpdate(_)
            | p::SessionUpdate::AvailableCommandsUpdate(_) => return Ok(()),
            _ if slot != self.chat.current => return Ok(()),
            p::SessionUpdate::ToolCall(tool) => namespace(slot, &mut tool.tool_call_id),
            p::SessionUpdate::ToolCallUpdate(tool) => namespace(slot, &mut tool.tool_call_id),
            _ => {}
        }
        if let Some(active) = &mut self.active
            && active.turn.slot == slot
        {
            active.turn.heard(&update);
            (self.output)(Output::Update(update));
        }
        Ok(())
    }
}

/// Child sessions can issue the same tool id in the shared editor thread.
fn namespace(slot: usize, id: &mut p::ToolCallId) {
    *id = p::ToolCallId::new(format!("{slot}/{id}"));
}
