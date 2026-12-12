//! The models and modes an agent offers: listed, picked, and noted when the
//! agent changes one itself.

use anyhow::Result;

use super::{
    Chat, Gone, Modes, Screen, Stopped, Target, Turn, Wanted, by_number, in_a_line, named,
    nickname, short,
};
use crate::acp::{self, Answer, Choice, Offer, RpcError, mode_option, models, protocol};
use crate::transport::printable;

/// `offer`'s choices as a list shows them, numbered, the one in use marked.
fn numbered(offer: &Offer) -> impl Iterator<Item = (&Choice, String)> {
    let width = offer.choices.len().to_string().len();
    offer
        .choices
        .iter()
        .enumerate()
        .map(move |(index, choice)| {
            let mark = if choice.id == offer.current { '*' } else { ' ' };
            let number = index + 1;
            (
                choice,
                format!("{mark} {number:>width$}) {}", named(choice)),
            )
        })
}

/// The choice of `offer` that `pick` names by its number in the list or by its id.
fn picked<'a>(offer: &'a Offer, pick: &str) -> Option<&'a Choice> {
    by_number(&offer.choices, pick)
        .or_else(|| offer.choices.iter().find(|choice| choice.id == pick))
}

impl Chat<'_> {
    /// Changes the model of the agent in `slot`, which is not in a turn, and
    /// waits for its answer. False when the agent stopped instead, which is said.
    pub(super) fn set_model_now(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        model: &str,
    ) -> Result<bool> {
        match self.set_idle_model(screen, slot, model) {
            Err(why) if why.is::<Gone>() && slot == self.current => Err(Stopped {
                id: self.seat(slot)?.id.clone(),
            }
            .into()),
            Err(why) if why.is::<Gone>() => {
                self.lost(screen, slot)?;
                Ok(false)
            }
            result => result.map(|()| true),
        }
    }

    pub(super) fn set_idle_model(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        model: &str,
    ) -> Result<()> {
        let Some((option, _)) = self.seat(slot)?.models.clone() else {
            return Ok(());
        };
        let Some(at) = self.seats.iter().position(|seat| seat.slot == slot) else {
            return Ok(());
        };
        let mut seat = self.seats.remove(at);
        let asking = acp::set_option(&seat.session, &option, model);
        let asked = self.answer(&mut seat.agent, slot, asking);
        self.seats.insert(at.min(self.seats.len()), seat);
        if asked.as_ref().is_err_and(|why| why.is::<Gone>()) {
            return Err(Gone.into());
        }
        let result = asked.map_err(|why| RpcError {
            code: 0,
            message: format!("{why:#}"),
        });
        self.model_answered(screen, slot, model, &result)
    }

    /// The working agent's models, numbered to pick from, then each other
    /// agent's, dimmed when it is not ready, since picking one moves there.
    pub(super) fn list_models(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let seat = self.seat(self.current)?;
        let mut lines = Vec::new();
        match &seat.models {
            Some((_, offer)) => {
                lines.push((seat.title.clone(), false));
                lines.extend(numbered(offer).map(|(_, line)| (line, false)));
                lines.push(("/model <number> changes the model.".to_owned(), false));
            }
            None => lines.push((format!("{} offers no choice of model.", seat.title), false)),
        }
        // Shown at once: the others take a moment to ask.
        screen.listed(&lines)?;
        let mut lines = Vec::new();
        // An agent's line, then its models indented, dimmed when not ready.
        let mut group = |head: String, offer: Option<&Offer>, ready: bool| {
            lines.push((head, false));
            for choice in offer.map_or_default(|offer| offer.choices.as_slice()) {
                lines.push((format!("    {}", named(choice)), !ready));
            }
        };
        for seat in self.seats.iter().filter(|seat| seat.slot != self.current) {
            let head = format!(
                "{} is in this chat: /{} moves to it",
                seat.title,
                short(&seat.id)
            );
            group(head, seat.models.as_ref().map(|(_, offer)| offer), true);
        }
        let looked = (self.place.others)();
        for other in looked
            .iter()
            .filter(|other| self.slot_of(&other.id).is_none())
        {
            let said = other.said.as_ref().ok();
            let ready = said.is_some_and(|said| said.sign_in.ready());
            group(
                other.state(),
                said.and_then(|said| said.models.as_ref()),
                ready,
            );
        }
        self.looked = Some(looked);
        screen.listed(&lines)
    }

    /// Moves to the model `pick`, by number here or by any agent's model's
    /// id or name. ⚠ A pick that names no model changes nothing.
    pub(super) fn pick_model(
        &mut self,
        screen: &mut Screen<'_, '_>,
        pick: &str,
    ) -> Result<Option<Turn>> {
        let seat = self.seat(self.current)?;
        let mine = seat
            .models
            .as_ref()
            .and_then(|(_, offer)| picked(offer, pick))
            .map(|choice| choice.id.clone());
        let target = match mine {
            Some(model) => Target {
                id: seat.id.clone(),
                name: seat.title.clone(),
                model: Some(model),
            },
            None if pick.parse::<usize>().is_ok() => {
                let said = if seat.models.is_none() {
                    "(this agent offers no choice of model)".to_owned()
                } else {
                    format!("(no model `{}` here: /model lists them)", printable(pick))
                };
                screen.aside(&said)?;
                return Ok(None);
            }
            None => match self.resolve(screen, pick)? {
                Some(target) => target,
                None => return Ok(None),
            },
        };
        let seat = self.seat(self.current)?;
        if !seat.stopped
            && target.id == seat.id
            && let (Some(model), Some((_, offer))) = (&target.model, &seat.models)
            && &offer.current == model
        {
            return screen
                .aside(&format!("(already on {})", printable(offer.name(model))))
                .map(|()| None);
        }
        self.go(screen, &target, "")
    }

    /// Asks the agent in `slot` for the model `model`, the answer to come.
    pub(super) fn change_model(&mut self, slot: usize, model: &str) -> Result<()> {
        let seat = self.seat_mut(slot)?;
        let Some((option, _)) = &seat.models else {
            return Ok(());
        };
        let request = seat
            .agent
            .request(acp::set_option(&seat.session, option, model))?;
        self.changing = Some((slot, request, Wanted::Model(model.to_owned())));
        Ok(())
    }

    /// Takes `options`, an agent's session options as it now says they are,
    /// and says so in the chat when the working agent's model has changed.
    fn models_said(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        options: &[protocol::SessionConfigOption],
    ) -> Result<()> {
        let Some(now) = models(options) else {
            return Ok(());
        };
        let current = self.current;
        let Ok(seat) = self.seat_mut(slot) else {
            return Ok(());
        };
        let before = seat.models.replace(now).map(|(_, offer)| offer.current);
        if slot == current
            && let Some((_, offer)) = &seat.models
            && before.as_deref() != Some(offer.current.as_str())
        {
            screen.note(&format!("(model: {})", printable(offer.current_name())))?;
        }
        Ok(())
    }

    /// The agent's answer to a change of its model to `picked`.
    pub(super) fn model_answered(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        picked: &str,
        result: &Result<Answer, RpcError>,
    ) -> Result<()> {
        let current = self.current;
        match result {
            Ok(Answer::Options(options)) if !options.is_empty() => {
                self.options_said(screen, slot, options)?;
                if let Some((_, offer)) = &self.seat(slot)?.models
                    && offer.current != picked
                {
                    let kept = printable(offer.current_name());
                    screen.note(&format!("(the agent kept the model {kept})"))?;
                }
            }
            // It agreed and said no more: the model is the one asked for.
            Ok(_) => {
                if let Some((_, offer)) = self.seat_mut(slot)?.models.as_mut() {
                    picked.clone_into(&mut offer.current);
                    if slot == current {
                        screen.note(&format!("(model: {})", printable(offer.name(picked))))?;
                    }
                }
            }
            Err(refusal) => screen.note(&format!(
                "(the agent did not change the model: {})",
                printable(&refusal.message)
            ))?,
        }
        Ok(())
    }

    /// Takes `options`, an agent's session options as it now says they are:
    /// its models and, where it offers them as an option, its modes.
    pub(super) fn options_said(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        options: &[protocol::SessionConfigOption],
    ) -> Result<()> {
        self.models_said(screen, slot, options)?;
        let (Some((option, offer)), Ok(seat)) = (mode_option(options), self.seat_mut(slot)) else {
            return Ok(());
        };
        let now = offer.current.clone();
        let held = Modes {
            option: Some(option),
            offer,
        };
        let before = seat.modes.replace(held).map(|modes| modes.offer.current);
        if before.as_deref() != Some(now.as_str()) {
            self.mode_noted(screen, slot)?;
        }
        Ok(())
    }

    /// Takes the mode an agent says its session is now in: one it moved to
    /// by itself, as much as one it was asked for.
    pub(super) fn mode_said(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        mode: Option<&str>,
    ) -> Result<()> {
        let (Some(mode), Ok(seat)) = (mode, self.seat_mut(slot)) else {
            return Ok(());
        };
        let Some(Modes { offer, .. }) = seat.modes.as_mut() else {
            return Ok(());
        };
        if offer.current == mode {
            return Ok(());
        }
        mode.clone_into(&mut offer.current);
        self.mode_noted(screen, slot)
    }

    /// Says the mode of the agent in `slot`, when it is the one working now.
    fn mode_noted(&self, screen: &mut Screen<'_, '_>, slot: usize) -> Result<()> {
        if slot == self.current
            && let Some(Modes { offer, .. }) = &self.seat(slot)?.modes
        {
            screen.note(&format!("(mode: {})", printable(offer.current_name())))?;
        }
        Ok(())
    }

    /// The working agent's modes, numbered to pick from, each with what the
    /// agent says of it.
    pub(super) fn list_modes(&self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let seat = self.seat(self.current)?;
        let Some(Modes { offer, .. }) = &seat.modes else {
            return screen.listed(&[(format!("{} offers no choice of mode.", seat.title), false)]);
        };
        let mut lines = vec![(seat.title.clone(), false)];
        for (choice, mut line) in numbered(offer) {
            let about = choice.about.as_deref().map_or_default(in_a_line);
            if !about.is_empty() {
                line.push_str(&format!(": {about}"));
            }
            lines.push((line, false));
        }
        lines.push(("/mode <number> changes the mode.".to_owned(), false));
        screen.listed(&lines)
    }

    /// Asks the working agent for the mode `pick`: its number in the list,
    /// its id, or its id or name as a line gives one. ⚠ A pick that names
    /// no one mode changes nothing.
    pub(super) fn pick_mode(&mut self, screen: &mut Screen<'_, '_>, pick: &str) -> Result<()> {
        let seat = self.seat(self.current)?;
        let Some(Modes { offer, .. }) = &seat.modes else {
            return screen.aside("(this agent offers no choice of mode)");
        };
        let wanted = pick.to_lowercase();
        let mut called = offer.choices.iter().filter(|choice| {
            choice.id.to_lowercase() == wanted || nickname(&choice.name) == wanted
        });
        let found = match (picked(offer, pick), called.next(), called.next()) {
            (Some(choice), _, _) | (None, Some(choice), None) => choice,
            (None, None, _) => {
                return screen.aside(&format!(
                    "(no mode `{}` here: /mode lists them)",
                    printable(pick)
                ));
            }
            (None, Some(_), Some(_)) => {
                return screen.aside(&format!(
                    "(`{}` could be more than one mode: /mode lists them, to pick by number)",
                    printable(pick)
                ));
            }
        };
        if found.id == offer.current {
            return screen.aside(&format!("(already in {})", printable(&found.name)));
        }
        let (slot, mode) = (seat.slot, found.id.clone());
        self.change_mode(slot, &mode)
    }

    /// Asks the agent in `slot` for the mode `mode`, the answer to come:
    /// through the session option that holds its modes, where one does.
    fn change_mode(&mut self, slot: usize, mode: &str) -> Result<()> {
        let seat = self.seat_mut(slot)?;
        let Some(Modes { option, .. }) = &seat.modes else {
            return Ok(());
        };
        let asked = match option {
            Some(option) => acp::set_option(&seat.session, option, mode),
            None => acp::set_mode(&seat.session, mode),
        };
        let request = seat.agent.request(asked)?;
        self.changing = Some((slot, request, Wanted::Mode(mode.to_owned())));
        Ok(())
    }

    /// The agent's answer to a change of its mode to `picked`.
    pub(super) fn mode_answered(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        picked: &str,
        result: &Result<Answer, RpcError>,
    ) -> Result<()> {
        let answer = match result {
            Ok(answer) => answer,
            Err(refusal) => {
                return screen.note(&format!(
                    "(the agent did not change the mode: {})",
                    printable(&refusal.message)
                ));
            }
        };
        let said = match answer {
            Answer::Options(options) if !options.is_empty() => Some(options),
            _ => None,
        };
        self.options_said(screen, slot, said.map_or(&[], Vec::as_slice))?;
        let Some(Modes { offer, .. }) = self.seat_mut(slot)?.modes.as_mut() else {
            return Ok(());
        };
        if offer.current == picked {
            return Ok(());
        }
        if said.is_some() {
            let kept = printable(offer.current_name());
            return screen.note(&format!("(the agent kept the mode {kept})"));
        }
        // It agreed and said no more: the mode is the one asked for.
        picked.clone_into(&mut offer.current);
        self.mode_noted(screen, slot)
    }
}
