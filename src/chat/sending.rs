//! A message on its way to an agent: asked about first, sent, and ended.

use std::time::Instant;

use anyhow::Result;
use serde_json::json;

use super::handoff::Stage;
use super::record::{Entry, told};
use super::screen::Screen;
use super::usage::count;
use super::{
    Chat, Ended, Seat, Stopped, Target, Turn, changes, evals, memories, not_discarded, runs,
};
use crate::acp;
use crate::acp::protocol;

pub(super) enum Recipient {
    Open(usize),
    Retry(Target),
}

/// What the person is asked a yes or no to.
pub(super) enum Asked {
    /// A hand-over shown to them, and the message that would follow it.
    Send {
        recipient: Recipient,
        message: String,
        hand_over: Option<String>,
        context_through: usize,
        /// The memories its session opens with, where it is a new one.
        opening: memories::Opening,
    },
    /// Files shown to them, to be put back as a snapshot has them.
    PutBack(changes::Plan),
    /// A run's work shown to them, to be put in the files here.
    Keep(runs::Keeping),
    /// The runs of those numbers, whose copies are to be deleted.
    Discard(Vec<usize>),
}

/// A question shown to the person, waiting for their yes.
pub(super) struct Pending {
    pub(super) asked: Asked,
    pub(super) shown: Instant,
}

impl Pending {
    /// `asked`, shown from now.
    pub(super) fn now(asked: Asked) -> Self {
        Self {
            asked,
            shown: Instant::now(),
        }
    }
}

impl Chat<'_> {
    /// Sends `message` to the agent in `slot`, with what it missed when it
    /// has missed anything: shown first for a yes, the first time.
    pub(super) fn send(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        message: &str,
    ) -> Result<Option<Turn>> {
        let Some(slot) = self.ready_seat(screen, slot)? else {
            return Ok(None);
        };
        // What changed in the files outside a turn is part of what it missed.
        self.look(screen)?;
        self.missed(screen)?;
        let seat = self.seat(slot)?;
        let hand_over = self.hand_over(seat);
        let needs_consent = !seat.trusted;
        let name = seat.title.clone();
        let opened = seat.opened;
        let handoff = slot != self.before.unwrap_or(self.current) || hand_over.is_some();
        if handoff {
            let prepared = self.prepare(slot, message, hand_over.as_deref(), false);
            if !self.journal_ready(screen, prepared)? {
                return Ok(None);
            }
        }
        match hand_over {
            Some(hand_over) if needs_consent => {
                let what = if self.check.is_some() {
                    "what the check found"
                } else {
                    "your message"
                };
                // A new session opens with this folder's memories, shown first.
                let opening = if opened {
                    None
                } else {
                    self.opening_shown(screen, &name)?
                };
                screen.shown(
                    &format!("Before {what}, {name} would be sent this to catch it up:"),
                    &hand_over,
                )?;
                // A no leaves the chat with the agent that last had a turn.
                let stays = self.before.unwrap_or(self.current);
                let no = if slot == stays {
                    "no sends nothing".to_owned()
                } else {
                    let stays = self.seat(stays).map_or_default(Seat::signed);
                    format!("no sends nothing, and {stays} stays")
                };
                screen.aside(&format!(
                    "? Send it to {name}? yes sends it with {what}; {no}"
                ))?;
                self.pending = Some(Pending::now(Asked::Send {
                    recipient: Recipient::Open(slot),
                    message: message.to_owned(),
                    hand_over: Some(hand_over),
                    context_through: self.record.entries.len(),
                    opening: memories::Opening::Shown(opening),
                }));
                Ok(None)
            }
            context => self.prompt(
                screen,
                slot,
                message,
                None,
                context.as_deref(),
                handoff,
                self.record.entries.len(),
                memories::Opening::Unshown,
            ),
        }
    }

    /// Sends `message` to the agent in `slot` if it is on `model`, the one
    /// the person named. ⚠ Never to another: a change it refused sends nothing.
    pub(super) fn send_on(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        model: &str,
        message: &str,
    ) -> Result<Option<Turn>> {
        if !self.seat(slot)?.on(model) {
            screen
                .note("(your message was not sent: the model you named is not the one in use)")?;
            return Ok(None);
        }
        self.send(screen, slot, message)
    }

    /// The person's answer to what was shown for a yes: a hand-over, files
    /// to put back, a run's work to keep, or a run to discard.
    pub(super) fn decide(
        &mut self,
        screen: &mut Screen<'_, '_>,
        pending: Pending,
        line: &str,
    ) -> Result<Option<Turn>> {
        let Some(approved) = screen.confirmation(pending.shown, line)? else {
            self.pending = Some(pending);
            return Ok(None);
        };
        let (recipient, message, hand_over, context_through, opening) = match pending.asked {
            Asked::Send {
                recipient,
                message,
                hand_over,
                context_through,
                opening,
            } => (recipient, message, hand_over, context_through, opening),
            Asked::PutBack(plan) => {
                if approved {
                    self.put_back(screen, plan)?;
                } else {
                    screen.note("(no file was put back)")?;
                }
                return Ok(None);
            }
            Asked::Keep(plan) => {
                if approved {
                    self.keep_put(screen, plan)?;
                } else {
                    screen.note("(nothing was kept: every file is as it was)")?;
                }
                return Ok(None);
            }
            Asked::Discard(ids) => {
                if approved {
                    for id in ids {
                        self.discarded(screen, id)?;
                    }
                } else {
                    screen.note(&not_discarded(&ids))?;
                }
                return Ok(None);
            }
        };
        if approved {
            let (slot, prepared) = match recipient {
                Recipient::Open(slot) => (slot, Ok(())),
                Recipient::Retry(target) => {
                    let Some(slot) = self.retry_slot(screen, &target)? else {
                        return Ok(None);
                    };
                    (
                        slot,
                        self.prepare(slot, &message, hand_over.as_deref(), true),
                    )
                }
            };
            let approved = prepared.and_then(|()| self.record.mark(Stage::Approved));
            if !self.journal_ready(screen, approved)? {
                return Ok(None);
            }
            self.record
                .write(json!({ "approved": self.seat(slot)?.id }));
            // The files may have changed while the question stood.
            self.look(screen)?;
            self.missed(screen)?;
            self.prompt(
                screen,
                slot,
                &message,
                None,
                hand_over.as_deref(),
                true,
                context_through,
                opening,
            )
        } else {
            let retry = matches!(recipient, Recipient::Retry(_));
            if !retry && self.record.mark(Stage::Declined).is_err() {
                screen.aside("(your decision could not be saved for recovery)")?;
            }
            if !retry && let Some(before) = self.before.take() {
                self.current = before;
            }
            let message = if retry {
                "retry cancelled"
            } else {
                "nothing was sent"
            };
            screen.note(&self.still(message))?;
            Ok(None)
        }
    }

    /// Sends `message` to the agent in `slot`, after `hand_over`, and makes
    /// it the one working now. A new session's first message opens with
    /// `opening`.
    #[expect(
        clippy::too_many_arguments,
        reason = "each part of a message is its own"
    )]
    pub(super) fn prompt(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        message: &str,
        blocks: Option<Vec<protocol::ContentBlock>>,
        hand_over: Option<&str>,
        handoff: bool,
        context_through: usize,
        opening: memories::Opening,
    ) -> Result<Option<Turn>> {
        if handoff {
            let sending = self.record.mark(Stage::Sending);
            if !self.journal_ready(screen, sending)? {
                return Ok(None);
            }
        }
        let moved = slot != self.current;
        self.select(slot);
        let seat = self.seat(slot)?;
        let (id, title, signed, session) = (
            seat.id.clone(),
            seat.title.clone(),
            seat.signed(),
            seat.session.clone(),
        );
        let notice = if moved || hand_over.is_some() {
            let sent = hand_over.map_or(0, |text| text.chars().count() as u64);
            let line = match (moved, sent) {
                (true, 0) => format!("(now {signed})"),
                (true, sent) => format!(
                    "(now {signed}; sent {} characters to catch it up)",
                    count(sent)
                ),
                (false, sent) => format!(
                    "({title} was sent {} characters to catch it up)",
                    count(sent)
                ),
            };
            Some(line)
        } else {
            None
        };
        let mut prompt = Vec::new();
        // A new session opens with this folder's memories, said once sent
        // where the person was not shown them first.
        let (opening, unshown) = match (self.seat(slot)?.opened, opening) {
            (true, _) => (None, false),
            (false, memories::Opening::Shown(block)) => (block, false),
            (false, memories::Opening::Unshown) => (self.opening(screen)?, true),
        };
        if let Some(block) = &opening {
            prompt.push(protocol::ContentBlock::from(block.text.as_str()));
        }
        if let Some(hand_over) = hand_over {
            prompt.push(protocol::ContentBlock::from(hand_over));
            self.record
                .write(json!({ "handOver": id, "text": hand_over }));
        }
        match blocks {
            Some(blocks) => prompt.extend(blocks),
            None => prompt.push(protocol::ContentBlock::from(message)),
        }
        let index = self.record.entries.len();
        // ⚠ Whoever sends has just looked at the files: the turn's changes
        // are counted from that snapshot.
        // What a check found is sent for the developer, who asked for the
        // check: each agent is told that, and not that they wrote it.
        let told = self.check.as_ref().map(|check| check.sent(&title));
        let row = json!({ "by": "developer", "to": id, "text": message });
        let row = changes::with(row, "told", told.as_deref());
        let row = changes::with(row, "snapshot", self.files.quiet());
        self.files.heed(&row);
        let entry = match told {
            Some(told) => Entry::Told(told),
            None => Entry::Developer {
                to: title.clone(),
                text: message.to_owned(),
            },
        };
        self.record.push(entry, row);
        let seat = self.seat_mut(slot)?;
        let request = seat.agent.request(acp::prompt_blocks(&session, prompt));
        // One that takes no message has stopped, as one that closes in its turn.
        let Ok(request) = request else {
            return Err(Stopped { id }.into());
        };
        seat.trusted = true;
        seat.opened = true;
        seat.seen.caught_up(context_through);
        seat.seen.spoke(index);
        if let Some(block) = &opening {
            self.gave(&signed, block);
            if unshown {
                screen.note(&format!(
                    "(this folder's memories {} went first: /memory shows them)",
                    evals::numbers(&block.given)
                ))?;
            }
        }
        if let Some(line) = notice {
            screen.note(&line)?;
        }
        let mut turn = Turn::new(slot, request, message);
        turn.handoff = handoff;
        Ok(Some(turn))
    }

    /// Records a turn that ended with `result`, signed by its agent, the
    /// files then as the snapshot `after` has them. Returns what it changed
    /// in them, in a line, when it changed any.
    pub(super) fn ended(
        &mut self,
        turn: &Turn,
        result: &Ended,
        after: Option<&str>,
    ) -> Option<String> {
        let Ok(seat) = self.seat(turn.slot) else {
            return None;
        };
        let (id, signed) = (seat.id.clone(), seat.signed());
        let stopped = match result {
            Ok(answer) => acp::stopped(answer.stop_reason).to_owned(),
            Err(refusal) => format!("error: {}", refusal.message),
        };
        let row = json!({ "by": id, "signed": signed, "text": turn.said, "files": turn.files, "stopped": stopped });
        let working = self
            .before
            .filter(|_| result.is_err() || turn.not_inserted)
            .and_then(|slot| self.seat(slot).ok())
            .map(|previous| previous.id.as_str());
        let row = changes::with(row, "working", working);
        let row = changes::with(row, "snapshot", after);
        let changed = self.files.heed(&row);
        let index = self.record.entries.len();
        self.record.push(
            Entry::Agent {
                by: signed.clone(),
                text: told(&turn.said, &stopped),
                files: turn.files.clone(),
                review: false,
                beside: None,
            },
            row,
        );
        if let Ok(seat) = self.seat_mut(turn.slot) {
            seat.seen.spoke(index);
        }
        changed.then(|| self.last_changed()).flatten()
    }

    /// The line saying the chat went back to the agent before, when the turn
    /// that ended was a newly joined agent's first and failed.
    pub(super) fn back_after(&mut self, delivered: bool) -> Option<String> {
        let before = self.before.take()?;
        if delivered {
            return None;
        }
        let failed = self.seat(self.current).ok()?.title.clone();
        self.seat(before).ok()?;
        self.current = before;
        Some(format!(
            "(back to {}: {failed}'s first turn failed)",
            self.working()
        ))
    }
}
