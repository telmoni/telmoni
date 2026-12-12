//! The agents in a chat, each at a seat: opened, found, chosen and lost.

use anyhow::{Context, Result};
use serde_json::json;

use super::screen::Screen;
use super::{Asked, Chat, Recipient, Target, board};
use crate::acp;
use crate::acp::{Agent, Offer, SignIn, called, mode_option, models, modes, protocol};
use crate::transport::{printable, printable_error};

/// An agent the chat has started, and its session.
pub(super) struct Seat {
    pub(super) slot: usize,
    pub(super) id: String,
    /// Its name as it gives it, printable.
    pub(super) title: String,
    pub(super) version: String,
    pub(super) agent: Agent,
    pub(super) stopped: bool,
    pub(super) session: String,
    /// Its models, when it offers a choice, and the id of the session option
    /// that holds them.
    pub(super) models: Option<(String, Offer)>,
    pub(super) modes: Option<Modes>,
    /// The commands of its own it says a line may start with, each with
    /// what it says of it.
    pub(super) commands: Vec<(String, String)>,
    /// How much of the record it has been told of, or wrote.
    pub(super) seen: Seen,
    /// Whether the person has seen and passed what it is sent to catch up.
    pub(super) trusted: bool,
    /// Whether its session has had its first message, which this folder's
    /// memories open.
    pub(super) opened: bool,
    /// Its plan, as it last reported it.
    pub(super) plan: Vec<board::Step>,
}

/// An agent's modes, and how a change of mode is asked for.
pub(super) struct Modes {
    /// The id of the session option that holds them; none when they are the
    /// session's own, changed as its mode.
    pub(super) option: Option<String>,
    pub(super) offer: Offer,
}

impl Modes {
    /// The modes a session `opened` says it has: as an option, the
    /// protocol's later way, where it says them both ways.
    fn said(opened: &protocol::NewSessionResponse) -> Option<Self> {
        if let Some((option, offer)) = opened.config_options.as_deref().and_then(mode_option) {
            return Some(Self {
                option: Some(option),
                offer,
            });
        }
        Some(Self {
            option: None,
            offer: modes(opened.modes.as_ref()?),
        })
    }
}

#[derive(Default)]
pub(super) struct Seen {
    pub(super) through: usize,
    pub(super) own: Vec<usize>,
}

impl Seen {
    pub(super) fn caught_up(&mut self, through: usize) {
        self.through = self.through.max(through);
        self.own.retain(|&entry| entry >= self.through);
    }

    pub(super) fn spoke(&mut self, index: usize) {
        if index == self.through {
            self.through += 1;
        } else {
            // A review can finish between this session's prompt and its reply.
            self.own.push(index);
        }
    }

    /// Takes back that `index` was seen, what was to carry it not sent.
    pub(super) fn missed(&mut self, index: usize) {
        if index < self.through {
            self.own.extend(index + 1..self.through);
            self.through = index;
        } else {
            self.own.retain(|&entry| entry != index);
        }
    }
}

impl Seat {
    /// Whether it is on `model`.
    pub(super) fn on(&self, model: &str) -> bool {
        self.models
            .as_ref()
            .is_some_and(|(_, offer)| offer.current == model)
    }

    /// Its name, and its model's when it says.
    pub(super) fn signed(&self) -> String {
        match &self.models {
            Some((_, offer)) => {
                format!("{} · {}", self.title, printable(offer.current_name()))
            }
            None => self.title.clone(),
        }
    }
}

impl Chat<'_> {
    pub(super) fn seat(&self, slot: usize) -> Result<&Seat> {
        self.seats
            .iter()
            .find(|seat| seat.slot == slot)
            .with_context(|| format!("no agent in slot {slot}"))
    }

    pub(super) fn seat_mut(&mut self, slot: usize) -> Result<&mut Seat> {
        self.seats
            .iter_mut()
            .find(|seat| seat.slot == slot)
            .with_context(|| format!("no agent in slot {slot}"))
    }

    /// The slot of the agent `id`, when the chat has started it.
    pub(super) fn slot_of(&self, id: &str) -> Option<usize> {
        self.seats
            .iter()
            .find(|seat| seat.id == id && !seat.stopped)
            .map(|seat| seat.slot)
    }

    pub(super) fn agent(&mut self, slot: usize) -> Result<&mut Agent> {
        Ok(&mut self.seat_mut(slot)?.agent)
    }

    /// Retain the last model offer so a stopped agent can be chosen again in a fresh session.
    pub(super) fn stop_seat(&mut self, slot: usize) -> Option<String> {
        let seat = self.seat_mut(slot).ok()?;
        if seat.stopped {
            return None;
        }
        seat.agent.stop();
        seat.stopped = true;
        let id = seat.id.clone();
        let other = super::Other {
            id: id.clone(),
            name: seat.title.clone(),
            said: Ok(acp::Said {
                version: Some(seat.version.clone()),
                sign_in: acp::SignIn::Unknown,
                models: seat.models.as_ref().map(|(_, offer)| offer.clone()),
                modes: None,
            }),
            sign_in_with: None,
        };
        if let Some(known) = &mut self.looked {
            known.retain(|old| old.id != id);
            known.push(other);
        }
        Some(id)
    }

    /// The sender's identity is needed until a handover has settled.
    pub(super) fn discard_stopped(&mut self) {
        self.seats.retain(|seat| {
            !seat.stopped || seat.slot == self.current || Some(seat.slot) == self.before
        });
    }

    /// A timed-out worker needs a new connection even if it reuses the same session ID.
    pub(super) fn ready_seat(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
    ) -> Result<Option<usize>> {
        let seat = self.seat(slot)?;
        if !seat.stopped {
            return Ok(Some(slot));
        }
        let target = Target {
            id: seat.id.clone(),
            name: seat.title.clone(),
            model: seat.models.as_ref().map(|(_, offer)| offer.current.clone()),
        };
        self.retry_slot(screen, &target)
    }

    /// Drops the idle agent in `slot`, which has stopped, and what waited on it.
    pub(super) fn lost(&mut self, screen: &mut Screen<'_, '_>, slot: usize) -> Result<()> {
        let Some(at) = self.seats.iter().position(|seat| seat.slot == slot) else {
            return Ok(());
        };
        let gone = self.seats.remove(at);
        screen.note(&format!(
            "({} stopped; naming it again starts it anew)",
            gone.title
        ))?;
        // A first turn that fails has nothing here to go back to.
        self.before.take_if(|before| *before == slot);
        let awaited = self.pending.take_if(|pending| {
            matches!(pending.asked, Asked::Send { recipient: Recipient::Open(to), .. } if to == slot)
        });
        if awaited.is_some() {
            if let Some(before) = self.before.take() {
                self.current = before;
            }
            screen.note(&self.still("nothing was sent"))?;
        }
        Ok(())
    }

    /// Opens a session with `agent`, started in `slot`, and says who it is.
    pub(super) fn open(&mut self, mut agent: Agent, slot: usize, id: String) -> Result<Seat> {
        let started = acp::started(self.answer(&mut agent, slot, acp::initialize())?)?;
        let opening = acp::new_session_with_servers(self.place.cwd, self.mcp_servers.clone());
        let opened = acp::opened(self.answer(&mut agent, slot, opening)?)?;
        let version = started
            .agent_info
            .as_ref()
            .map(|info| info.version.as_str());
        let seat = Seat {
            slot,
            title: called(&started),
            version: printable(version.unwrap_or_default()),
            id,
            session: opened.session_id.to_string(),
            stopped: false,
            models: opened.config_options.as_deref().and_then(models),
            modes: Modes::said(&opened),
            commands: Vec::new(),
            seen: Seen::default(),
            // Sending a reopened chat's past is shown first, as any hand-over is.
            trusted: slot == 0 && self.record.entries.is_empty(),
            opened: false,
            plan: Vec::new(),
            agent,
        };
        self.record.write(json!({
            "agent": seat.id, "name": seat.title, "version": seat.version, "session": seat.session,
        }));
        Ok(seat)
    }

    /// A chain of selections can still return to the writer that last had a turn.
    pub(super) fn select(&mut self, slot: usize) {
        if slot != self.current {
            if self.before == Some(slot) {
                self.before = None;
            } else {
                self.before.get_or_insert(self.current);
            }
            self.current = slot;
        }
    }

    /// The slot of `target`'s agent, started with a session first when it is
    /// not in the chat; none when it cannot be, which is said, the agent
    /// working now staying.
    pub(super) fn seat_up(
        &mut self,
        screen: &mut Screen<'_, '_>,
        target: &Target,
    ) -> Result<Option<usize>> {
        if let Some(slot) = self.slot_of(&target.id) {
            return Ok(Some(slot));
        }
        let signed_out = self.looked.iter().flatten().find(|other| {
            other.id == target.id
                && other
                    .said
                    .as_ref()
                    .is_ok_and(|said| said.sign_in == SignIn::SignedOut)
        });
        if let Some(other) = signed_out {
            screen.aside(&format!("({}; nothing was sent)", other.state()))?;
            return Ok(None);
        }
        screen.aside(&format!("(starting {})", target.name))?;
        match self.start_seat(target) {
            Ok(slot) => Ok(Some(slot)),
            Err(why) => {
                screen.note(&self.still(&format!(
                    "{} could not be started: {}",
                    target.name,
                    printable_error(&why)
                )))?;
                Ok(None)
            }
        }
    }

    pub(super) fn start_seat(&mut self, target: &Target) -> Result<usize> {
        let slot = self.next_slot;
        self.next_slot += 1;
        let agent = (self.place.start)(&target.id, slot)?;
        let seat = self.open(agent, slot, target.id.clone())?;
        self.seats.push(seat);
        Ok(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What was to carry an entry not sent, the entry is missed again, and
    /// no other is.
    #[test]
    fn an_entry_whose_message_was_not_sent_is_missed_again() {
        let mut seen = Seen::default();
        seen.caught_up(3);
        seen.spoke(3);
        seen.spoke(6);
        assert_eq!((seen.through, seen.own.clone()), (4, vec![6]));
        seen.missed(6);
        assert_eq!((seen.through, seen.own.clone()), (4, vec![]));
        seen.missed(1);
        assert_eq!((seen.through, seen.own.clone()), (1, vec![2, 3]));
    }
}
