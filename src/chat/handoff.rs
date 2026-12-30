//! A message's way to another agent: shown for a yes with what goes before
//! it, sent, and each step kept, so that one cut short is known to be.

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Chat;
use super::folder::MESSAGE;
use super::names::Target;
use super::questions::Asked;
use super::record::{Record, speaks};
use super::screen::{Screen, lines};
use super::seats::{Seat, Seen};
use super::turn::Turn;
use crate::text::printable;

/// What a message that stayed here is told of, before who works on.
pub(super) const NOT_SENT: &str = "nothing was sent; ";

/// What ends the name of the file, beside the chat's record, in which a person
/// changes what an agent would be sent.
pub const EDITED: &str = "handover.md";

pub(super) enum Recipient {
    Open(usize),
    Retry(Target),
}

/// A message on its way to an agent, as the person was shown it.
pub(super) struct Delivery {
    pub(super) message: String,
    /// What goes before it to catch the agent up, and how much of the record
    /// the agent knows with that.
    pub(super) hand_over: Option<String>,
    /// None where what it missed waits for another message.
    pub(super) context_through: Option<usize>,
    /// What of that is kept from it, by the places in the record.
    pub(super) held_back: Vec<usize>,
    /// The entry of the same message as it was sent before, where it was.
    pub(super) again: Option<usize>,
    /// Where the person changes what goes before it, once they asked to.
    edited: Option<PathBuf>,
    /// What the person is asked of it, where they are.
    question: String,
    /// The model it goes to; none when the agent names none.
    model: Option<String>,
    /// Whether the chat moved to the agent for it, which is said as it goes.
    pub(super) moved: bool,
    /// Whether the record has it as a hand-off, each step of which it keeps.
    pub(super) journaled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Stage {
    Prepared,
    Approved,
    Sending,
    Received,
    Rejected,
    Declined,
}

#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Change {
    id: u64,
    retry_of: Option<u64>,
    sender: String,
    sender_session: String,
    recipient: String,
    recipient_session: String,
    model: Option<String>,
    context: Option<String>,
    message: String,
    stage: Stage,
    /// Which entries of the record are its message, sent to its recipient:
    /// more than one where an attempt cut short was tried again.
    #[serde(skip)]
    attempts: Vec<usize>,
    /// The one cut short that this took the place of.
    #[serde(skip)]
    earlier: Option<Box<Change>>,
}

impl Change {
    /// The last one the record's `lines` hold, as they leave it.
    pub(super) fn last(lines: &[Value]) -> Option<Self> {
        let mut last: Option<Self> = None;
        let mut entries = 0;
        for line in lines {
            let begun = line.get("handoff");
            let begun = begun.and_then(|saved| Self::deserialize(saved).ok());
            if let Some(mut change) = begun {
                change.after(last.take());
                last = Some(change);
            } else if let Some(change) = &mut last {
                let its = |key: &str| line.get(key).and_then(Value::as_u64) == Some(change.id);
                let stage = line.get("stage").filter(|_| its("change"));
                let tried = its("attempt");
                if let Some(stage) = stage.and_then(|stage| Stage::deserialize(stage).ok()) {
                    change.stage = stage;
                }
                if let Some(context) = line.get("context").filter(|_| its("change")) {
                    change.context = context.as_str().map(str::to_owned);
                }
                if tried {
                    change.attempts.push(entries);
                }
            }
            entries += usize::from(speaks(line));
        }
        last
    }

    /// Has it follow `last`: as one more attempt at that where it is one,
    /// else in the place of that where it was cut short.
    fn after(&mut self, last: Option<Self>) {
        let last = last.map(Self::standing);
        if let Some(last) = last.filter(|last| self.retry_of == Some(last.id) || last.cut_short()) {
            if self.retry_of == Some(last.id) {
                self.attempts = last.attempts;
            } else {
                self.earlier = Some(Box::new(last));
            }
        }
    }

    /// The one to tell of and to try again: this, or where it was declined
    /// the one it took the place of, if any.
    pub(super) fn standing(self) -> Self {
        match self.earlier {
            Some(earlier) if self.stage == Stage::Declined => *earlier,
            earlier => Self { earlier, ..self },
        }
    }

    /// Whether nothing says that its recipient has its message.
    fn cut_short(&self) -> bool {
        matches!(
            self.stage,
            Stage::Sending | Stage::Prepared | Stage::Approved
        )
    }

    /// The entries of the record that are its message.
    pub(super) fn attempts(&self) -> &[usize] {
        &self.attempts
    }

    /// Whether its message was sent, and nothing says what became of it.
    pub(super) fn unknown(&self) -> bool {
        self.stage == Stage::Sending
    }

    /// What `/handoff` shows: how it stands, and what was sent or was to be.
    pub(super) fn show(&self, screen: &mut Screen<'_, '_>) -> Result<()> {
        screen.listed(&[(self.summary(), false)])?;
        if let Some(model) = &self.model {
            screen.listed(&[(format!("Saved model: {}", printable(model)), false)])?;
        }
        if let Some(context) = &self.context {
            screen.shown("Saved context:", context)?;
        }
        screen.shown("Saved message:", &self.message)
    }

    pub(super) fn summary(&self) -> String {
        let outcome = match self.stage {
            Stage::Prepared => "prepared; sending never started. /retry previews the saved message",
            Stage::Approved => "approved; sending never started. /retry previews the saved message",
            Stage::Sending => {
                "delivery unknown. /retry previews a possible duplicate and asks before sending"
            }
            Stage::Received => "the receiving agent answered; the message will not be repeated",
            Stage::Rejected => {
                "the receiving agent returned an error; the previous agent kept the chat"
            }
            Stage::Declined => "declined; nothing was sent",
        };
        let (from, to) = (printable(&self.sender), printable(&self.recipient));
        if from == to {
            // The agent working here, told what it had missed.
            return format!("(last handoff to {to}: {outcome})");
        }
        format!("(last handoff from {from} to {to}: {outcome})")
    }
}

impl Record {
    pub(super) fn mark(&mut self, stage: Stage) -> Result<()> {
        let Some(change) = self.change.as_ref() else {
            anyhow::bail!("the handoff has no journal entry");
        };
        let working = if stage == Stage::Received {
            &change.recipient
        } else {
            &change.sender
        };
        self.checkpoint(&json!({"change": change.id, "stage": stage, "working": working}))?;
        if let Some(change) = &mut self.change {
            change.stage = stage;
        }
        Ok(())
    }

    /// Keeps that `context` goes before the last hand-off's message now, as the
    /// person changed it.
    fn edited(&mut self, context: Option<&str>) -> Result<()> {
        let Some(change) = self.change.as_mut() else {
            return Ok(());
        };
        change.context = context.map(str::to_owned);
        let row = json!({ "change": change.id, "context": context });
        self.checkpoint(&row)
    }

    /// Keeps that the entry `index` is the last hand-off's message, where
    /// this is one: its id, for the entry's row.
    pub(super) fn attempt(&mut self, handoff: bool, index: usize) -> Option<u64> {
        let change = self.change.as_mut().filter(|_| handoff)?;
        change.attempts.push(index);
        Some(change.id)
    }
}

impl Chat<'_> {
    /// Sends `message` to the agent working now, on the model `named` where
    /// the person named one, with what it missed when it has missed
    /// anything: that is shown first for a yes, but where the agent that last
    /// had a turn goes on and has passed one before. Whether the chat has just
    /// `moved` to it is said as it goes. Where the message is the one of the
    /// entry `again`, which another agent did not answer, that is no part of
    /// what goes before it, and is shown first whoever goes on.
    pub(super) fn send(
        &mut self,
        screen: &mut Screen<'_, '_>,
        message: &str,
        named: Option<&str>,
        moved: bool,
        again: Option<usize>,
    ) -> Result<Option<Turn>> {
        let slot = self.current;
        if !self.may_work(screen, slot)? {
            return self.unsent(screen, slot).map(|()| None);
        }
        // What changed in the files outside a turn is part of what it missed.
        self.look(screen)?;
        self.keeps_all_late(screen)?;
        self.missed(screen)?;
        if message.starts_with('/') {
            self.hear_commands(screen, slot)?;
        }
        if !self.hear_out(screen, slot)? || !self.stands(screen, slot, named)? {
            return Ok(None);
        }
        self.share(&self.seat(slot)?.id);
        let seat = self.seat(slot)?;
        let seen = &seat.standing.seen;
        let missed = self.hand_over_to(&seat.id, seen, again.as_slice(), false);
        // ⚠ An agent takes a command of its own only where a message begins
        // with it: nothing goes before one.
        let alone = missed.is_some() && seat.takes(message);
        let mut delivery = Delivery {
            message: message.to_owned(),
            hand_over: missed.filter(|_| !alone),
            context_through: (!alone).then_some(self.record.entries.len()),
            held_back: self.held_back(&seat.id, &seat.standing.seen),
            again,
            edited: None,
            question: String::new(),
            model: seat.model().map(str::to_owned),
            moved,
            journaled: false,
        };
        let (signed, trusted) = (seat.signed(), seat.standing.trusted);
        let stays = self.before.unwrap_or(self.current);
        if alone && slot != stays {
            // The chat moves to it unasked: what it missed, which goes with
            // the next message, is shown first whatever it has passed before.
            self.seat_mut(slot)?.standing.trusted = false;
        }
        if slot != stays || delivery.hand_over.is_some() {
            let prepared = self.prepare(slot, &delivery, false);
            delivery.journaled = prepared.is_ok();
            // With its own agent the chat goes on once its record is lost, as
            // any message does: no line there says that this one was begun.
            let goes_on = slot == stays && self.record.lost();
            if !goes_on && !self.journal_ready(screen, slot, prepared)? {
                return Ok(None);
            }
        }
        // Who comes back to the chat is shown what it would be told too.
        let goes_on = trusted && slot == stays && again.is_none();
        if delivery.hand_over.is_none() || goes_on {
            return self.prompt(screen, slot, delivery);
        }
        // A no leaves the chat with the agent that last had a turn.
        let no = if slot == stays {
            "no sends nothing".to_owned()
        } else {
            let stays = self.seat(stays).map_or_default(Seat::signed);
            format!("no sends nothing, and {stays} stays")
        };
        let edit = self.may_edit();
        delivery.question =
            format!("? Send it to {signed}? yes sends it with your message; {edit}{no}");
        let heading = format!("Before your message, {signed} would be sent this to catch it up:");
        self.put(
            screen,
            &heading,
            "Your message:",
            Recipient::Open(slot),
            delivery,
        )?;
        Ok(None)
    }

    /// Waits until nothing else is at work in the folder, which is then held for
    /// the agent in `slot`, a message being for it. False where the person
    /// would not wait, where that agent has stopped, or where its provider cannot
    /// confirm the required review mode.
    fn may_work(&mut self, screen: &mut Screen<'_, '_>, slot: usize) -> Result<bool> {
        Ok(self.alone(screen, Some(slot), &MESSAGE)?
            && self.may_be_sent(screen, slot)?
            && self.holds(screen, Some(slot), &MESSAGE)?)
    }

    /// Mark only a hand-off that has already been prepared for this attempt.
    pub(super) fn declined(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        prepared: bool,
    ) -> Result<Option<Turn>> {
        if prepared && self.record.mark(Stage::Declined).is_err() {
            screen.aside("(that it was not sent could not be saved for recovery)")?;
        }
        self.unsent(screen, slot).map(|()| None)
    }

    /// Leaves the chat with the agent that last had a turn, a message to the
    /// one in `slot` not having been sent as the person would not wait.
    fn unsent(&mut self, screen: &mut Screen<'_, '_>, slot: usize) -> Result<()> {
        // Of one that has stopped it is said already.
        let Ok(seat) = self.seat(slot) else {
            return Ok(());
        };
        let wanted = seat.signed();
        self.back();
        if slot == self.current {
            return Ok(());
        }
        self.stays(screen, NOT_SENT, wanted)
    }

    /// What a question says of changing what it shows, where there is a file
    /// to do so in.
    fn may_edit(&self) -> &'static str {
        match self.record.path {
            Some(_) => "edit lets you change it first; ",
            None => "",
        }
    }

    /// Shows what would go before the message of `delivery`, under `heading`,
    /// and that message under `message`, and asks for a yes.
    fn put(
        &mut self,
        screen: &mut Screen<'_, '_>,
        heading: &str,
        message: &str,
        recipient: Recipient,
        delivery: Delivery,
    ) -> Result<()> {
        if let Some(hand_over) = &delivery.hand_over {
            screen.preview(heading, hand_over)?;
            let id = match &recipient {
                Recipient::Open(slot) => self.seat(*slot)?.id.clone(),
                Recipient::Retry(target) => target.id.clone(),
            };
            if let Some(line) = self.room(&id, hand_over) {
                screen.aside(&line)?;
            }
        }
        screen.preview(message, &delivery.message)?;
        let question = delivery.question.clone();
        self.ask(screen, &question, Asked::Send(recipient, delivery))
    }

    /// Whether `line` asks to change what the question that stands is about to
    /// send.
    pub(super) fn edits(&self, asked: &Asked, line: &str) -> bool {
        let shown = |delivery: &Delivery| delivery.hand_over.is_some() || delivery.edited.is_some();
        matches!(asked, Asked::Send(_, delivery) if shown(delivery))
            && self.record.path.is_some()
            && line.trim().eq_ignore_ascii_case("edit")
    }

    /// Gives the person what would go before their message as a file, to change
    /// it there: it is shown again before it goes. The question still stands.
    pub(super) fn edit(&mut self, screen: &mut Screen<'_, '_>, asked: Asked) -> Result<()> {
        let Asked::Send(recipient, mut delivery) = asked else {
            return Ok(());
        };
        let path = self
            .record
            .path
            .as_ref()
            .map(|path| path.with_extension(EDITED));
        let whom = match &recipient {
            Recipient::Open(slot) => self.seat(*slot)?.title.clone(),
            Recipient::Retry(target) => target.name.clone(),
        };
        if let Some(path) = path {
            let known = delivery.edited.is_some() && path.is_file();
            let written = match known {
                // Asked for once more, it is as they left it.
                true => Ok(()),
                false => super::shared::write(&path, delivery.hand_over.as_deref().unwrap_or("")),
            };
            screen.settle()?;
            match written {
                Ok(()) => {
                    screen.aside(&format!(
                        "(change it in {}, save it, and answer yes to see it as it would go. \
                         What you take out there is still in the copy of the chat that {whom} \
                         can read: /exclude keeps a message out of both)",
                        path.display()
                    ))?;
                    delivery.edited = Some(path);
                }
                Err(why) => screen.aside(&format!(
                    "(it could not be written to {}: {why})",
                    path.display()
                ))?,
            }
        }
        let question = delivery.question.clone();
        self.ask(screen, &question, Asked::Send(recipient, delivery))
    }

    /// `delivery` with what the person changed in it, shown again for a yes:
    /// none where that is what they were shown last.
    fn as_edited(
        &mut self,
        screen: &mut Screen<'_, '_>,
        recipient: Recipient,
        mut delivery: Delivery,
    ) -> Result<Option<(Recipient, Delivery)>> {
        let Some(path) = delivery.edited.clone() else {
            return Ok(Some((recipient, delivery)));
        };
        let now = std::fs::read(&path)
            .with_context(|| format!("could not read {}", path.display()))
            .map(|now| lines(&String::from_utf8_lossy(&now)));
        let now = match now {
            Ok(now) => (!now.trim().is_empty()).then_some(now),
            Err(why) => {
                screen.aside(&format!("({why:#}; nothing was sent)"))?;
                let question = delivery.question.clone();
                self.ask(screen, &question, Asked::Send(recipient, delivery))?;
                return Ok(None);
            }
        };
        if now == delivery.hand_over {
            let _ = std::fs::remove_file(&path);
            return Ok(Some((recipient, delivery)));
        }
        delivery.hand_over = now;
        if matches!(recipient, Recipient::Open(_)) {
            let saved = self.record.edited(delivery.hand_over.as_deref());
            if saved.is_err() {
                screen.aside("(your changes could not be saved for recovery)")?;
            }
        }
        if delivery.hand_over.is_none() {
            screen.aside("(with your changes nothing goes before your message)")?;
        }
        self.put(
            screen,
            "With your changes, this would go before the message:",
            "Your message:",
            recipient,
            delivery,
        )?;
        Ok(None)
    }

    /// Whether the agent in `slot` is on `model`, where one is given. ⚠ Else
    /// nothing is sent, which is said, and the chat stays with the agent
    /// that last had a turn.
    fn stands(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        model: Option<&str>,
    ) -> Result<bool> {
        let seat = self.seat(slot)?;
        let Some(model) = model.filter(|model| seat.model() != Some(*model)) else {
            return Ok(true);
        };
        let offer = seat.models.as_ref().map(|(_, offer)| offer);
        let name = printable(offer.map_or(model, |offer| offer.name(model)));
        let title = seat.title.clone();
        screen.note(&format!("({title} is no longer on {name})"))?;
        self.back();
        self.stays(screen, NOT_SENT, format!("{title} · {name}"))?;
        Ok(false)
    }

    /// Sends `delivery` to `recipient`, the person having said yes to it,
    /// or no.
    pub(super) fn deliver(
        &mut self,
        screen: &mut Screen<'_, '_>,
        recipient: Recipient,
        delivery: Delivery,
        yes: bool,
    ) -> Result<Option<Turn>> {
        let retry = matches!(recipient, Recipient::Retry(_));
        if !yes {
            if let Some(path) = &delivery.edited {
                let _ = std::fs::remove_file(path);
            }
            let wanted = match &recipient {
                Recipient::Open(slot) => self.seat(*slot)?.signed(),
                Recipient::Retry(target) => self.called(target),
            };
            if !retry && self.record.mark(Stage::Declined).is_err() {
                screen.aside("(your decision could not be saved for recovery)")?;
            }
            if !retry {
                self.back();
            }
            let why = if retry { "retry cancelled; " } else { NOT_SENT };
            self.stays(screen, why, wanted)?;
            // What a pipe sends after its no was written to follow it.
            if screen.terminal.is_none() {
                self.astray = None;
            }
            return Ok(None);
        }
        let Some((recipient, mut delivery)) = self.as_edited(screen, recipient, delivery)? else {
            return Ok(None);
        };
        let slot = match recipient {
            Recipient::Open(slot) => slot,
            Recipient::Retry(target) => match self.reach(screen, &target, NOT_SENT)? {
                Some(slot) => slot,
                None => return Ok(None),
            },
        };
        if !self.may_work(screen, slot)? {
            return self.declined(screen, slot, !retry);
        }
        // The files may have changed while the question stood, and the agent
        // its model.
        self.look(screen)?;
        self.keeps_all_late(screen)?;
        self.missed(screen)?;
        if !self.hear_out(screen, slot)? || !self.stands(screen, slot, delivery.model.as_deref())? {
            return Ok(None);
        }
        let prepared = if retry {
            delivery.journaled = true;
            self.prepare(slot, &delivery, true)
        } else {
            Ok(())
        };
        if delivery.journaled {
            let approved = prepared.and_then(|()| self.record.mark(Stage::Approved));
            if !self.journal_ready(screen, slot, approved)? {
                return Ok(None);
            }
        }
        self.record
            .write(&json!({ "approved": self.seat(slot)?.id }));
        self.prompt(screen, slot, delivery)
    }
}

impl Chat<'_> {
    /// Whether what sending to the agent in `slot` rests on is `recorded`:
    /// else nothing is sent, which is said.
    pub(super) fn journal_ready(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        recorded: Result<()>,
    ) -> Result<bool> {
        if recorded.is_ok() {
            return Ok(true);
        }
        self.back();
        if slot != self.current {
            let title = self.seat(slot)?.title.clone();
            self.strays(title, false);
        }
        screen.aside(
            "(the handoff could not be saved; nothing was sent. The current chat can continue)",
        )?;
        Ok(false)
    }

    /// Records that `delivery` is about to go to the agent in `slot`, once
    /// more where it is a `retry`.
    fn prepare(&mut self, slot: usize, delivery: &Delivery, retry: bool) -> Result<()> {
        let from = self.seat(self.before.unwrap_or(self.current))?;
        let to = self.seat(slot)?;
        let last = self.record.change.clone();
        let again = last.clone().map(Change::standing).filter(|_| retry);
        let mut change = Change {
            id: last.as_ref().map_or(1, |last| last.id.saturating_add(1)),
            retry_of: again.map(|previous| previous.id),
            sender: from.id.clone(),
            sender_session: from.session.id().to_string(),
            recipient: to.id.clone(),
            recipient_session: to.session.id().to_string(),
            model: delivery.model.clone(),
            context: delivery.hand_over.clone(),
            message: delivery.message.clone(),
            stage: Stage::Prepared,
            attempts: Vec::new(),
            earlier: None,
        };
        change.after(last);
        self.record
            .checkpoint(&json!({"handoff": change, "working": change.sender}))?;
        self.record.change = Some(change);
        Ok(())
    }

    /// Shows what sending the last hand-off's message again would send, if
    /// nothing says its recipient has it, and asks whether to. ⚠ What goes
    /// before it is what the recipient's session now lacks: the one it was
    /// first written for may be gone.
    pub(super) fn retry(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let last = self.record.change.clone().map(Change::standing);
        let Some(change) = last.filter(Change::cut_short) else {
            return screen.aside("(no interrupted handoff to retry)");
        };
        let id = &change.recipient;
        let mut slot = self.slot_of(id);
        if slot.is_none() && !self.place.agents.iter().any(|(added, _)| added == id) {
            return screen.aside(&format!(
                "(the saved recipient `{}` is unavailable; nothing was sent)",
                printable(id)
            ));
        }
        let target = Target {
            name: self.title_of(id),
            id: id.clone(),
            model: change.model.clone(),
        };
        // What it lacks rests on whether it opens the session it had here.
        if slot.is_none() && self.record.sessions.of(id).is_some() {
            let itself = Target {
                name: target.name.clone(),
                id: id.clone(),
                model: None,
            };
            slot = self.reach(screen, &itself, NOT_SENT)?;
            if slot.is_none() {
                return Ok(());
            }
        }
        // What changed in the files outside a turn is part of what it missed.
        self.look(screen)?;
        self.keeps_all_late(screen)?;
        self.share(id);
        let seat = slot.and_then(|slot| self.seat(slot).ok());
        let seen = seat.map_or_else(Seen::default, |seat| seat.standing.seen.clone());
        let name = target.name.clone();
        let edit = self.may_edit();
        let delivery = Delivery {
            hand_over: self.hand_over_to(id, &seen, change.attempts(), change.unknown()),
            context_through: Some(self.record.entries.len()),
            held_back: self.held_back(id, &seen),
            again: change.attempts().last().copied(),
            edited: None,
            question: format!("? Send this to {name}? yes sends it; {edit}no cancels the retry"),
            model: change.model,
            message: change.message,
            moved: false,
            journaled: false,
        };
        if let Some(model) = &delivery.model {
            screen.aside(&format!("Saved model: {}", printable(model)))?;
        }
        // The attempt that may have got through stays the last one recorded
        // until the person says yes to another.
        self.put(
            screen,
            &format!("Before the message, {name} would be sent this to catch it up:"),
            "Saved message:",
            Recipient::Retry(target),
            delivery,
        )
    }
}
