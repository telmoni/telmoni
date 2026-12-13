//! Whom a line is for: the names a person can type and the agents they find.

use anyhow::Result;

use super::screen::Screen;
use super::{COMMANDS, Chat, Name, chat_command, in_a_line, short};
use crate::acp::Choice;
use crate::output::printable;

/// What a line that names an agent or a model asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    /// The agent's id.
    pub(super) id: String,
    /// Its name, printable.
    pub(super) name: String,
    /// The model, by its id, when one was named.
    pub(super) model: Option<String>,
}

/// Whether a line's `wanted`, in lower case, names `choice`: by its id, or
/// by its name as a line can give it.
pub(super) fn answers_to(choice: &Choice, wanted: &str) -> bool {
    choice.id.to_lowercase() == wanted || nickname(&choice.name) == wanted
}

/// Whether `name` can be listed to be typed as `/name`: printable as it is,
/// read back whole, and none of the chat's own commands.
fn listable(name: &str) -> bool {
    let line = format!("/{name}");
    printable(name) == name && addressed(&line) == Some((name, "")) && !own(&line)
}

/// A model's name as a line can give it: lower case, spaces as hyphens.
fn nickname(name: &str) -> String {
    name.trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
}

/// A model as a list names it: its name, and its id to pick it by.
pub(super) fn named(choice: &Choice) -> String {
    if choice.name == choice.id {
        printable(&choice.id)
    } else {
        format!("{}  ({})", printable(&choice.name), printable(&choice.id))
    }
}

/// A line that names an agent or a model: `/<name> message`, or
/// `/<name> = message`; the message may be empty.
pub(super) fn addressed(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim().strip_prefix('/')?;
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(rest.len());
    let (name, message) = rest.split_at_checked(end)?;
    if name.is_empty() {
        return None;
    }
    let message = message.trim_start();
    let message = message.strip_prefix('=').unwrap_or(message).trim();
    Some((name, message))
}

impl Chat<'_> {
    /// What `name` names: one agent, or one model of one agent. One that
    /// names none, or several, is said, and nothing is sent.
    pub(super) fn resolve(
        &mut self,
        screen: &mut Screen<'_, '_>,
        name: &str,
    ) -> Result<Option<Target>> {
        let mut found = self.matching(name);
        if found.is_empty() && self.looked.is_none() {
            // Another agent's models are known only once it is asked.
            screen.hint("(asking your other agents what they offer)\n")?;
            self.looked = Some((self.place.others)());
            found = self.matching(name);
        }
        match found.as_slice() {
            [one] => Ok(Some(one.clone())),
            [] => {
                screen.aside(&format!(
                    "(no agent or model is called `{}`: /model lists them; nothing was sent)",
                    printable(name)
                ))?;
                Ok(None)
            }
            several => {
                let named: Vec<String> = several
                    .iter()
                    .map(|target| match &target.model {
                        Some(model) => format!("/{}/{}", short(&target.id), printable(model)),
                        None => format!("/{}", short(&target.id)),
                    })
                    .collect();
                screen.aside(&format!(
                    "(`{}` could be {}: name one of them; nothing was sent)",
                    printable(name),
                    named.join(" or ")
                ))?;
                Ok(None)
            }
        }
    }

    /// Every agent and model `name` could mean, as far as the chat knows.
    fn matching(&self, name: &str) -> Vec<Target> {
        let lowered = name.to_lowercase();
        // `agent/model` names one agent's model where another has its name.
        let (agent, wanted) = match lowered.split_once('/') {
            Some((agent, model)) => (Some(agent), model),
            None => (None, lowered.as_str()),
        };
        let theirs = |id: &str| agent.is_none_or(|agent| agent == id || agent == short(id));
        let mut found: Vec<Target> = Vec::new();
        // One agent is one target, under whichever name the chat has for it.
        let mut add = |target: Target| {
            let known = |one: &Target| one.id == target.id && one.model == target.model;
            if !found.iter().any(known) {
                found.push(target);
            }
        };
        let agents = self
            .seats
            .iter()
            .map(|seat| (seat.id.clone(), seat.title.clone()))
            .chain(
                self.place
                    .agents
                    .iter()
                    .map(|(id, name)| (id.clone(), printable(name))),
            );
        for (id, title) in agents {
            if agent.is_none() && (short(&id) == wanted || id == wanted) {
                add(Target {
                    id,
                    name: title,
                    model: None,
                });
            }
        }
        let offers = self
            .seats
            .iter()
            .filter_map(|seat| {
                Some((
                    seat.id.as_str(),
                    seat.title.clone(),
                    &seat.models.as_ref()?.1,
                ))
            })
            .chain(self.looked.iter().flatten().filter_map(|other| {
                let offer = other.said.as_ref().ok()?.models.as_ref()?;
                Some((other.id.as_str(), printable(&other.name), offer))
            }));
        for (id, title, offer) in offers.filter(|(id, _, _)| theirs(id)) {
            for choice in &offer.choices {
                if answers_to(choice, wanted) {
                    add(Target {
                        id: id.to_owned(),
                        name: title.clone(),
                        model: Some(choice.id.clone()),
                    });
                }
            }
        }
        found
    }

    /// The names a line can start with, as far as the chat knows: its own
    /// commands, each agent, each model, and the working agent's commands.
    /// ⚠ One is listed only under a name that is drawn as it is, and that
    /// reaches it and nothing else.
    pub(super) fn names(&self) -> Vec<Name> {
        let mut names: Vec<Name> = COMMANDS
            .iter()
            .map(|(name, about)| Name {
                name: (*name).to_owned(),
                about: (*about).to_owned(),
                dim: false,
            })
            .collect();
        let mut of_models = Vec::new();
        self.names_seated(&mut names, &mut of_models);
        self.names_unseated(&mut names, &mut of_models);
        names.append(&mut of_models);
        names.extend(self.names_theirs());
        names
    }

    /// The working agent's own commands.
    fn theirs(&self) -> &[(String, String)] {
        let working = self.seat(self.current).ok();
        working.map_or_default(|seat| seat.commands.as_slice())
    }

    /// The first of `tried` that a line can start with to reach `target`.
    fn name_for(&self, target: Target, tried: &[String], about: String, dim: bool) -> Option<Name> {
        let reaches = |name: &&String| {
            listable(name)
                && !self.theirs().iter().any(|(command, _)| command == *name)
                && self.matching(name) == std::slice::from_ref(&target)
        };
        let name = tried.iter().find(reaches)?.clone();
        Some(Name { name, about, dim })
    }

    /// An agent under its short id, else its whole one.
    fn name_of_agent(&self, id: &str, title: &str, about: String, dim: bool) -> Option<Name> {
        let target = Target {
            id: id.to_owned(),
            name: title.to_owned(),
            model: None,
        };
        self.name_for(target, &[short(id).to_owned(), id.to_owned()], about, dim)
    }

    /// A model under the short name its own name gives, behind its agent's
    /// where another model shares it, else under its id.
    fn name_of_model(
        &self,
        (id, title): (&str, &str),
        choice: &Choice,
        state: Option<&str>,
        dim: bool,
    ) -> Option<Name> {
        let target = Target {
            id: id.to_owned(),
            name: title.to_owned(),
            model: Some(choice.id.clone()),
        };
        let (by, name, whole) = (short(id), nickname(&choice.name), choice.id.to_lowercase());
        let tried = [
            name.clone(),
            format!("{by}/{name}"),
            whole.clone(),
            format!("{by}/{whole}"),
        ];
        let mut about = format!("{title} · {}", printable(&choice.name));
        if let Some(state) = state {
            about.push_str(" · ");
            about.push_str(state);
        }
        self.name_for(target, &tried, about, dim)
    }

    /// The agents started in the chat, and their models.
    fn names_seated(&self, names: &mut Vec<Name>, of_models: &mut Vec<Name>) {
        for seat in self.seats.iter().filter(|seat| !seat.stopped) {
            let here = if seat.slot == self.current {
                "working now"
            } else {
                "in this chat"
            };
            let about = format!("{} · {here}", seat.signed());
            names.extend(self.name_of_agent(&seat.id, &seat.title, about, false));
            let offer = seat.models.as_ref().map(|(_, offer)| offer);
            for choice in offer.map_or_default(|offer| offer.choices.as_slice()) {
                let state = offer.is_some_and(|offer| choice.id == offer.current);
                let state = state.then_some(here);
                of_models.extend(self.name_of_model((&seat.id, &seat.title), choice, state, false));
            }
        }
    }

    /// The person's agents not started in the chat, and the models they
    /// said they offer.
    fn names_unseated(&self, names: &mut Vec<Name>, of_models: &mut Vec<Name>) {
        let asked = || self.looked.iter().flatten();
        let rest = self.place.agents.iter();
        for (id, name) in rest.filter(|(id, _)| self.slot_of(id).is_none()) {
            let title = printable(name);
            let (about, dim) = match asked().find(|other| other.id == *id) {
                Some(other) => {
                    let (state, ready) = other.standing();
                    (format!("{title} · {state}"), !ready)
                }
                None => (title.clone(), false),
            };
            names.extend(self.name_of_agent(id, &title, about, dim));
        }
        for other in asked().filter(|other| self.slot_of(&other.id).is_none()) {
            let (state, ready) = other.standing();
            let offer = other
                .said
                .as_ref()
                .ok()
                .and_then(|said| said.models.as_ref());
            for choice in offer.map_or_default(|offer| offer.choices.as_slice()) {
                let title = printable(&other.name);
                of_models.extend(self.name_of_model(
                    (&other.id, &title),
                    choice,
                    Some(state),
                    !ready,
                ));
            }
        }
    }

    /// The working agent's own commands a line reaches: the chat's own
    /// command of that name is the one it reaches.
    fn names_theirs(&self) -> Vec<Name> {
        let working = self.seat(self.current).ok();
        let title = working.map_or_default(|seat| seat.title.as_str());
        let reached = |(name, _): &&(String, String)| listable(name);
        let named = |(name, about): &(String, String)| {
            let about = in_a_line(about);
            Name {
                name: name.clone(),
                about: if about.is_empty() {
                    format!("{title}'s own command")
                } else {
                    format!("{title} · {about}")
                },
                dim: false,
            }
        };
        self.theirs().iter().filter(reached).map(named).collect()
    }
}

/// Whether `line` starts with one of the chat's own commands.
fn own(line: &str) -> bool {
    COMMANDS
        .iter()
        .any(|(command, _)| chat_command(line, command).is_some())
}
