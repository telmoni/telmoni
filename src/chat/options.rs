//! An agent's models and modes: what it offers, how one is picked, and what
//! the agent then says.

use anyhow::Result;
use serde_json::{Value, json};

use super::Chat;
use super::names::{Target, in_a_line, is_called, named};
use super::output::Output;
use super::turn::Turn;
use crate::acp::{CheckError, Offer, Protocol, RpcError, SignIn, TO_SIGN_IN};
use crate::text::printable;

/// How a session's option, its model among them, is changed.
const SET_OPTION: &str = "session/set_config_option";

/// How a session's mode is changed where no option holds its modes.
const SET_MODE: &str = "session/set_mode";

/// Shift+Tab names the agent as it was shown when the mode was picked.
pub(super) fn mode_pick(pick: &str) -> (&str, Option<&str>) {
    match pick.rsplit_once(" @") {
        Some((mode, id)) => (mode, Some(id)),
        None => (pick, None),
    }
}

/// An agent's modes, and how a change of mode is asked for.
pub(super) struct Modes {
    /// The id of the session option that holds them; none when they are the
    /// session's own, changed as its mode.
    option: Option<String>,
    pub(super) offer: Offer,
    // An empty reply to a config change is insufficient for a review.
    confirmed: bool,
}

impl Modes {
    pub(super) fn offers(&self, id: &str) -> bool {
        self.offer.choices.iter().any(|choice| choice.id == id)
    }

    pub(super) fn confirms(&self, id: &str) -> bool {
        self.confirmed && self.offer.current == id && self.offers(id)
    }

    /// Whether its agent said that it is in the mode it is taken to be in.
    pub(super) fn is_confirmed(&self) -> bool {
        self.confirmed
    }

    /// The modes a session `opened` says it has.
    pub(super) fn said(protocol: Protocol, opened: &Value) -> Option<Self> {
        let (option, offer) = protocol.modes(opened)?;
        Some(Self {
            option,
            offer,
            confirmed: true,
        })
    }
}

/// A change asked of an agent, by the id of what was asked for, and of what
/// it was on then.
pub(super) enum Wanted {
    Model(String, String),
    Mode {
        id: String,
        was: String,
        review: bool,
    },
}

impl Chat<'_> {
    /// Whether the agent in `slot` says it is on `model`, its id or what a
    /// line calls it, asked to change to it where it is on another. ⚠ What it
    /// does not confirm is said, and nothing meant for that model is then
    /// sent to it.
    pub(super) fn on_model(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        model: &str,
    ) -> Result<bool> {
        let seat = self.seat(slot)?;
        let title = &seat.title;
        let Some((option, offer)) = &seat.models else {
            screen.note(&format!("({title} offers no choice of model here)"))?;
            return Ok(false);
        };
        if offer.current == model {
            return Ok(true);
        }
        let called = model.to_lowercase();
        let mut named = offer.choices.iter().filter(|one| is_called(one, &called));
        let exactly = offer.choices.iter().find(|choice| choice.id == model);
        let model = match (exactly, named.next(), named.next()) {
            (Some(choice), _, _) | (None, Some(choice), None) => choice.id.clone(),
            (None, first, _) => {
                let how_many = first.map_or("no", |_| "more than one");
                let model = printable(model);
                screen.note(&format!("({title} offers {how_many} model `{model}` here)"))?;
                return Ok(false);
            }
        };
        if offer.current == model {
            return Ok(true);
        }
        let params = seat.session.choosing(option, &model);
        let wanted = Wanted::Model(model.clone(), offer.current.clone());
        self.change(screen, slot, SET_OPTION, params, wanted)?;
        Ok(self
            .seat(slot)
            .is_ok_and(|seat| seat.model() == Some(model.as_str())))
    }

    /// Takes `result`, the answer of the agent in `slot` to a change of
    /// what it was asked for.
    pub(super) fn answered(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        wanted: &Wanted,
        result: &Result<Value, RpcError>,
    ) -> Result<()> {
        self.heed(slot, result);
        match wanted {
            Wanted::Model(model, was) => self.model_answered(screen, slot, (model, was), result),
            Wanted::Mode { id, was, review } => {
                self.mode_answered(screen, slot, (id, was), *review, result)
            }
        }
    }

    /// The choice the number `pick` picks: from the list last shown of the
    /// working agent's models or `modes`, else from `offer`. ⚠ The person picks
    /// from the list they saw, whatever the agent has said since.
    fn numbered(&self, pick: &str, modes: bool, offer: &Offer) -> Option<String> {
        let at = pick.parse::<usize>().ok()?.checked_sub(1)?;
        match self.listed.get(&modes) {
            Some((slot, ids)) if *slot == self.current => ids.get(at).cloned(),
            _ => Some(offer.choices.get(at)?.id.clone()),
        }
    }

    /// The working agent's models, numbered to pick from, then each other
    /// agent's, dimmed when it is not ready, since picking one moves there.
    pub(super) fn list_models(&mut self, screen: &mut Output<'_, '_>) -> Result<()> {
        let seat = self.seat(self.current)?;
        let mut lines = Vec::new();
        match &seat.models {
            Some((_, offer)) => {
                lines.push((seat.title.clone(), false));
                let width = offer.choices.len().to_string().len();
                for (index, choice) in offer.choices.iter().enumerate() {
                    let mark = if choice.id == offer.current { '*' } else { ' ' };
                    let number = index + 1;
                    lines.push((format!("{mark} {number:>width$}) {}", named(choice)), false));
                }
                lines.push(("/model <number> changes the model.".to_owned(), false));
            }
            None => lines.push((format!("{} offers no choice of model.", seat.title), false)),
        }
        let offer = seat.models.as_ref().map(|(_, offer)| offer);
        let ids =
            offer.map_or_default(|offer| offer.choices.iter().map(|one| one.id.clone()).collect());
        self.listed.insert(false, (self.current, ids));
        // Shown at once: the others take a moment to ask.
        screen.listed(&lines)?;
        if !self.ask_others(screen)? {
            return Ok(());
        }
        let mut lines = Vec::new();
        // An agent's line, then its models indented, dimmed when not ready.
        let mut group = |head: String, offer: Option<&Offer>, ready: bool, why: Option<&str>| {
            lines.push((head, false));
            if let Some(why) = why {
                lines.push((format!("    models: {why}"), true));
            }
            for choice in offer.map_or_default(|offer| offer.choices.as_slice()) {
                lines.push((format!("    {}", named(choice)), !ready));
            }
        };
        for seat in self.seats.iter().filter(|seat| seat.slot != self.current) {
            let by = self.reaching(&seat.id, None);
            let head = format!("{} is in this chat: /{by} moves to it", seat.title);
            let models = seat.models.as_ref().map(|(_, offer)| offer);
            group(
                head,
                models,
                true,
                models.is_none().then_some("no choice in this session"),
            );
        }
        let others = self.looked.iter().flatten();
        for other in others.filter(|other| self.slot_of(&other.id).is_none()) {
            let said = other.said.as_ref().ok();
            group(
                other.state(&self.reaching(&other.id, None)),
                said.and_then(|said| said.models.as_ref()),
                other.standing().1,
                said.filter(|said| said.capabilities.sessions && said.sign_in != SignIn::SignedOut)
                    .and_then(|said| said.models_problem("working folder"))
                    .as_deref(),
            );
        }
        screen.listed(&lines)
    }

    /// Moves to the model `pick`, by number here or by any agent's model's
    /// id or name. ⚠ A pick that names no model changes nothing.
    pub(super) fn pick_model(
        &mut self,
        screen: &mut Output<'_, '_>,
        pick: &str,
    ) -> Result<Option<Turn>> {
        let seat = self.seat(self.current)?;
        let offer = seat.models.as_ref().map(|(_, offer)| offer);
        let picked = offer.and_then(|offer| {
            let mine = offer.choices.iter().find(|choice| choice.id == pick);
            self.numbered(pick, false, offer)
                .or_else(|| Some(mine?.id.clone()))
        });
        let target = match picked {
            Some(model) => Target {
                id: seat.id.clone(),
                name: seat.title.clone(),
                model: Some(model),
            },
            None if pick.parse::<usize>().is_ok() => {
                screen.aside(&if seat.models.is_none() {
                    "(this agent offers no choice of model)".to_owned()
                } else {
                    format!("(no model `{}` here: /model lists them)", printable(pick))
                })?;
                self.strays(format!("model `{}`", printable(pick)), true);
                return Ok(None);
            }
            None => match self.resolve(screen, pick)? {
                Some(target) => target,
                None => {
                    self.strays(format!("`{}`", printable(pick)), false);
                    return Ok(None);
                }
            },
        };
        let seat = self.seat(self.current)?;
        if target.id == seat.id
            && let (Some(model), Some((_, offer))) = (&target.model, &seat.models)
            && &offer.current == model
        {
            screen.aside(&format!("(already on {})", printable(offer.name(model))))?;
            self.astray = None;
            return Ok(None);
        }
        self.go(screen, &target, "", None)
    }

    /// Takes `options`, an agent's session options as it now says they are,
    /// and says so in the chat when the working agent's model has changed.
    fn models_said(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        options: Option<&Value>,
    ) -> Result<()> {
        let current = self.current;
        let (Some(options), Ok(seat)) = (options.filter(|all| all.is_array()), self.seat_mut(slot))
        else {
            return Ok(());
        };
        // They are all it has: without one for the model, it offers no choice.
        let before = std::mem::replace(&mut seat.models, seat.protocol.models(options));
        let before = before.map(|(_, offer)| offer.current);
        if slot != current || before.as_deref() == seat.model() {
            return Ok(());
        }
        screen.note(&match &seat.models {
            Some((_, offer)) => format!("(model: {})", printable(offer.name(&offer.current))),
            None => format!("({} no longer offers a choice of model)", seat.title),
        })
    }

    /// The agent's answer to a change of its model to `picked`, it being on
    /// `was`.
    fn model_answered(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        (picked, was): (&str, &str),
        result: &Result<Value, RpcError>,
    ) -> Result<()> {
        let current = self.current;
        match result {
            Ok(answer) if answer.get("configOptions").is_some() => {
                self.options_said(screen, slot, answer.get("configOptions"))?;
                if let Some((_, offer)) = &self.seat(slot)?.models
                    && offer.current != picked
                {
                    screen.note(&not_taken("model", offer, picked, was))?;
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
            Err(refusal) => screen.note(&change_refused("model", refusal))?,
        }
        Ok(())
    }

    /// Takes `options`, an agent's session options as it now says they are:
    /// its models and, where it offers them as an option, its modes.
    pub(super) fn options_said(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        options: Option<&Value>,
    ) -> Result<()> {
        self.models_said(screen, slot, options)?;
        let current = self.current;
        let (Some(options), Ok(seat)) = (options.filter(|all| all.is_array()), self.seat_mut(slot))
        else {
            return Ok(());
        };
        seat.effort = seat.protocol.effort(options);
        let Some((option, offer)) = seat.protocol.mode_option(options) else {
            // An option that is no longer among them can no longer be set.
            let removed = seat.modes.take_if(|modes| modes.option.is_some());
            if slot == current && removed.is_some() {
                screen.note(&format!(
                    "({} no longer offers a choice of mode)",
                    seat.title
                ))?;
            }
            return Ok(());
        };
        let now = offer.current.clone();
        let held = Modes {
            option: Some(option),
            confirmed: true,
            offer,
        };
        let before = seat.modes.replace(held).map(|modes| modes.offer.current);
        if before.as_deref() != Some(now.as_str()) {
            self.mode_noted(screen, slot)?;
        }
        Ok(())
    }

    /// The working agent's modes, numbered to pick from, each with what the
    /// agent says of it.
    pub(super) fn list_modes(&mut self, screen: &mut Output<'_, '_>) -> Result<()> {
        let seat = self.seat(self.current)?;
        let Some(Modes { offer, .. }) = &seat.modes else {
            return screen.listed(&[(format!("{} offers no choice of mode.", seat.title), false)]);
        };
        let mut lines = vec![(seat.title.clone(), false)];
        let width = offer.choices.len().to_string().len();
        for (index, choice) in offer.choices.iter().enumerate() {
            let mark = if choice.id == offer.current { '*' } else { ' ' };
            let number = index + 1;
            let mut line = format!("{mark} {number:>width$}) {}", named(choice));
            let about = choice.about.as_deref().map_or_default(in_a_line);
            if !about.is_empty() {
                line.push_str(&format!(": {about}"));
            }
            lines.push((line, false));
        }
        lines.push(("/mode <number> changes the mode.".to_owned(), false));
        let ids = offer.choices.iter().map(|one| one.id.clone()).collect();
        self.listed.insert(true, (self.current, ids));
        screen.listed(&lines)
    }

    /// Asks the working agent for the mode `pick`: `next` for the one behind the
    /// one it is in, its number in the list, its id, or its id or name as a line
    /// gives one. ⚠ A pick that names
    /// no one mode changes nothing.
    pub(super) fn pick_mode(
        &mut self,
        screen: &mut Output<'_, '_>,
        pick: &str,
        bound: Option<&str>,
    ) -> Result<()> {
        let seat = self.seat(self.current)?;
        let (slot, title) = (seat.slot, seat.title.clone());
        if self.reviews(&seat.id) {
            return screen
                .aside("(this agent reviews here. Use /reviewer off before changing its mode.)");
        }
        // ⚠ One picked by what the screen showed is that mode of that agent, whatever
        // either has moved to since.
        if let Some(id) = bound.filter(|id| *id != seat.id) {
            let of = self.title_of(id);
            screen.aside(&format!(
                "(mode not changed: it was picked for {of}, and {title} works now)"
            ))?;
            // A failed switch still guards everything typed for the other agent,
            // including unbound mode and model choices behind this one.
            if self.astray.as_ref().is_none_or(|failed| failed.here) {
                self.strays(format!("mode `{}` of {of}", printable(pick)), true);
            }
            return Ok(());
        }
        let Some(Modes { offer, .. }) = &seat.modes else {
            screen.aside("(this agent offers no choice of mode)")?;
            self.strays(format!("mode `{}`", printable(pick)), true);
            return Ok(());
        };
        let wanted = pick.to_lowercase();
        // ⚠ One that an agent calls so can still be picked by its number.
        let numbered = match pick {
            "next" => offer.next(),
            pick if bound.is_some() => {
                let mut ids = offer.choices.iter().map(|choice| &choice.id);
                ids.find(|id| *id == pick).cloned()
            }
            pick => self.numbered(pick, true, offer),
        };
        let exactly = offer.choices.iter().find(|choice| choice.id == pick);
        let mut named = offer.choices.iter().filter(|one| is_called(one, &wanted));
        let found = match (exactly, named.next(), named.next()) {
            _ if numbered.is_some() => numbered,
            (Some(choice), _, _) | (None, Some(choice), None) => Some(choice.id.clone()),
            (None, None, _) => {
                screen.aside(&format!(
                    "(no mode `{}` here: /mode lists them)",
                    printable(pick)
                ))?;
                None
            }
            (None, Some(_), Some(_)) => {
                screen.aside(&format!(
                    "(`{}` could be more than one mode: /mode lists them, to pick by number)",
                    printable(pick)
                ))?;
                None
            }
        };
        let Some(mode) = found else {
            self.strays(format!("mode `{}`", printable(pick)), true);
            return Ok(());
        };
        let name = printable(offer.name(&mode));
        if mode == offer.current {
            self.astray = None;
            return screen.aside(&format!("(already in {name})"));
        }
        if !offer.choices.iter().any(|choice| choice.id == mode) {
            screen.aside(&format!("({title} does not offer that mode here)"))?;
            self.strays(format!("{title} in {name}"), true);
            return Ok(());
        }
        if self.set_mode(screen, slot, &mode, false)? {
            self.astray = None;
        } else {
            self.strays(format!("{title} in {name}"), true);
        }
        Ok(())
    }

    /// Selects an exact ACP mode id. Only an offered id can be selected.
    pub(super) fn set_mode(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        mode: &str,
        review: bool,
    ) -> Result<bool> {
        let seat = self.seat_mut(slot)?;
        let Some(modes) = seat.modes.as_mut().filter(|m| m.offers(mode)) else {
            return Ok(false);
        };
        // A notification during the request is authoritative even when it
        // repeats the previous mode and the response itself is empty.
        modes.confirmed = false;
        let Modes { option, offer, .. } = modes;
        let (method, params) = match option {
            Some(option) => (SET_OPTION, seat.session.choosing(option, mode)),
            None => (
                SET_MODE,
                json!({ "sessionId": **seat.session.id(), "modeId": mode }),
            ),
        };
        let wanted = Wanted::Mode {
            id: mode.to_owned(),
            was: offer.current.clone(),
            review,
        };
        Ok(self.change(screen, slot, method, params, wanted)?
            && self.seat(slot).is_ok_and(|seat| seat.mode() == Some(mode)))
    }

    /// Takes the mode an agent says its session is now in: one it moved to
    /// by itself, as much as one it was asked for.
    pub(super) fn mode_said(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        mode: Option<&str>,
    ) -> Result<()> {
        let (Some(mode), Ok(seat)) = (mode, self.seat_mut(slot)) else {
            return Ok(());
        };
        let Some(Modes {
            offer, confirmed, ..
        }) = seat.modes.as_mut()
        else {
            return Ok(());
        };
        *confirmed = true;
        if offer.current == mode {
            return Ok(());
        }
        mode.clone_into(&mut offer.current);
        self.mode_noted(screen, slot)
    }

    /// Says the mode of the agent in `slot`, when it is the one working now.
    fn mode_noted(&self, screen: &mut Output<'_, '_>, slot: usize) -> Result<()> {
        if slot == self.current
            && let Some(Modes { offer, .. }) = &self.seat(slot)?.modes
        {
            screen.note(&format!(
                "(mode: {})",
                printable(offer.name(&offer.current))
            ))?;
        }
        Ok(())
    }

    /// The agent's answer to a change of its mode to `picked`, it being in
    /// `was`.
    fn mode_answered(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        (picked, was): (&str, &str),
        review: bool,
        result: &Result<Value, RpcError>,
    ) -> Result<()> {
        let answer = match result {
            Ok(answer) => answer,
            Err(refusal) => return screen.note(&change_refused("mode", refusal)),
        };
        let said = answer.get("configOptions");
        self.options_said(screen, slot, said)?;
        let Some(Modes {
            offer,
            option,
            confirmed,
        }) = self.seat_mut(slot)?.modes.as_mut()
        else {
            return Ok(());
        };
        if *confirmed && offer.current == picked {
            return Ok(());
        }
        if *confirmed || said.is_some() || offer.current != was {
            return screen.note(&not_taken("mode", offer, picked, was));
        }
        // Legacy set_mode acknowledges the change with an empty object.
        // A config option must be reported back before a review can use it.
        *confirmed = option.is_none() && answer.is_object();
        if review && !*confirmed {
            return Ok(());
        }
        picked.clone_into(&mut offer.current);
        self.mode_noted(screen, slot)
    }
}

fn change_refused(kind: &str, refusal: &RpcError) -> String {
    match CheckError::refused(refusal) {
        CheckError::Unsupported => format!("(the agent does not support changing the {kind})"),
        CheckError::SignInRequired => format!("(to change the {kind}, {TO_SIGN_IN})"),
        _ => format!(
            "(the agent did not change the {kind}: {})",
            printable(&refusal.message)
        ),
    }
}

/// What is said of an agent that is not on `picked`, of its `offer` of each
/// `kind`, though it was asked for that: it kept what it `was` on, or took
/// another.
fn not_taken(kind: &str, offer: &Offer, picked: &str, was: &str) -> String {
    let named = |id: &str| printable(offer.name(id));
    let now = named(&offer.current);
    if offer.current == was {
        format!("(the agent kept the {kind} {now})")
    } else {
        format!("(the agent took the {kind} {now}, not {})", named(picked))
    }
}
