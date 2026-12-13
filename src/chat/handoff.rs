//! Durable boundaries around a prompt crossing from one client session to another.
use serde::{Deserialize, Serialize};

use super::{Asked, Chat, Pending, Recipient, Record, Screen, Target, Turn};
use crate::output::{printable, printable_error};
use anyhow::Result;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Stage {
    Prepared,
    Approved,
    Sending,
    Inserted,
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
}

impl Change {
    pub(super) fn last(lines: &[Value]) -> Option<Self> {
        let (at, mut change) = lines
            .iter()
            .enumerate()
            .rev()
            .find_map(|(at, line)| Some((at, Self::deserialize(line.get("handoff")?).ok()?)))?;
        for line in lines.iter().skip(at + 1) {
            if line.get("change").and_then(Value::as_u64) == Some(change.id)
                && let Some(stage) = line.get("stage").and_then(|s| Stage::deserialize(s).ok())
            {
                change.stage = stage;
            }
        }
        Some(change)
    }

    pub(super) fn show_payload(&self, screen: &mut Screen<'_, '_>) -> Result<()> {
        if let Some(model) = &self.model {
            screen.aside(&format!("Saved model: {}", printable(model)))?;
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
            Stage::Inserted => {
                "the receiving agent accepted the prompt; the message will not be repeated"
            }
            Stage::Received => "the receiving agent answered; the message will not be repeated",
            Stage::Rejected => {
                "the receiving agent returned an error; the previous agent kept the chat"
            }
            Stage::Declined => "declined; nothing was sent",
        };
        format!(
            "(last handoff from {} to {}: {outcome})",
            printable(&self.sender),
            printable(&self.recipient)
        )
    }
}

impl Record {
    pub(super) fn sending(&self) -> Option<u64> {
        self.change
            .as_ref()
            .filter(|c| c.stage == Stage::Sending)
            .map(|c| c.id)
    }

    pub(super) fn finish_handoff(
        &mut self,
        turn: &Turn,
        result: &super::Ended,
        replied: bool,
    ) -> Result<()> {
        if !turn.handoff || !replied {
            return Ok(());
        }
        let stage = if turn.delivered(result) {
            Stage::Received
        } else if self
            .change
            .as_ref()
            .is_some_and(|c| c.stage == Stage::Inserted)
        {
            return Ok(());
        } else {
            Stage::Rejected
        };
        self.mark(stage)
    }

    pub(super) fn mark(&mut self, stage: Stage) -> Result<()> {
        let Some(change) = self.change.as_ref() else {
            anyhow::bail!("the handoff has no journal entry");
        };
        let working = if stage == Stage::Received {
            &change.recipient
        } else {
            &change.sender
        };
        self.checkpoint(json!({"change": change.id, "stage": stage, "working": working}))?;
        if let Some(change) = &mut self.change {
            change.stage = stage;
            if stage == Stage::Approved {
                let approval = json!({"approved": change.recipient});
                self.write(approval);
            }
        }
        Ok(())
    }
}

impl Chat<'_> {
    pub(super) fn journal_ready(
        &mut self,
        screen: &mut Screen<'_, '_>,
        recorded: Result<()>,
    ) -> Result<bool> {
        let Err(why) = recorded else {
            return Ok(true);
        };
        if let Some(previous) = self.before.take() {
            self.current = previous;
        }
        screen.aside(&format!(
            "(the handoff could not be saved: {}; nothing was sent. The current chat can continue)",
            printable_error(&why)
        ))?;
        Ok(false)
    }

    pub(super) fn prepare(
        &mut self,
        slot: usize,
        message: &str,
        context: Option<&str>,
        retry: bool,
    ) -> Result<()> {
        let from = self.seat(self.before.unwrap_or(self.current))?;
        let to = self.seat(slot)?;
        let change = Change {
            id: self
                .record
                .change
                .as_ref()
                .map_or(1, |change| change.id.saturating_add(1)),
            retry_of: self
                .record
                .change
                .as_ref()
                .filter(|_| retry)
                .map(|previous| previous.id),
            sender: from.id.clone(),
            sender_session: from.session.clone(),
            recipient: to.id.clone(),
            recipient_session: to.session.clone(),
            model: to.models.as_ref().map(|(_, offer)| offer.current.clone()),
            context: context.map(str::to_owned),
            message: message.to_owned(),
            stage: Stage::Prepared,
        };
        self.record
            .checkpoint(json!({"handoff": change, "working": change.sender}))?;
        self.record.change = Some(change);
        Ok(())
    }

    pub(super) fn retry(&mut self, screen: &mut Screen<'_, '_>) -> Result<Option<Turn>> {
        let Some(change) = self.record.change.clone().filter(|change| {
            matches!(
                change.stage,
                Stage::Sending | Stage::Prepared | Stage::Approved
            )
        }) else {
            screen.aside("(no interrupted handoff to retry)")?;
            return Ok(None);
        };
        if self.slot_of(&change.recipient).is_none()
            && !self
                .place
                .agents
                .iter()
                .any(|(id, _)| *id == change.recipient)
        {
            screen.aside(&format!(
                "(the saved recipient `{}` is unavailable; nothing was sent)",
                printable(&change.recipient)
            ))?;
            return Ok(None);
        }
        let target = Target {
            name: printable(&change.recipient),
            id: change.recipient.clone(),
            model: change.model.clone(),
        };
        // A session not yet opened opens with this folder's memories.
        let opened = self
            .slot_of(&change.recipient)
            .and_then(|slot| self.seat(slot).ok())
            .is_some_and(|seat| seat.opened);
        let opening = if opened {
            None
        } else {
            self.opening_shown(screen, &target.name)?
        };
        change.show_payload(screen)?;
        screen.aside(&format!(
            "? Send this to {}? yes sends it; no cancels the retry",
            target.name
        ))?;
        // Keep the earlier uncertain attempt until someone explicitly approves its replacement.
        self.pending = Some(Pending::now(Asked::Send {
            recipient: Recipient::Retry(target),
            message: change.message,
            hand_over: change.context,
            // A saved prompt may contain only a delta for an earlier session.
            context_through: 0,
            opening: super::memories::Opening::Shown(opening),
        }));
        Ok(None)
    }

    pub(super) fn retry_slot(
        &mut self,
        screen: &mut Screen<'_, '_>,
        target: &Target,
    ) -> Result<Option<usize>> {
        let Some(slot) = self.seat_up(screen, target)? else {
            return Ok(None);
        };
        if let Some(model) = &target.model
            && !self.seat(slot)?.on(model)
        {
            if !self.set_model_now(screen, slot, model)? {
                screen.note(&self.still("nothing was sent"))?;
                return Ok(None);
            }
            if !self.seat(slot)?.on(model) {
                screen.aside("(the saved model is unavailable; nothing was sent)")?;
                return Ok(None);
            }
        }
        Ok(Some(slot))
    }
}
