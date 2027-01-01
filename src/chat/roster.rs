//! What the screen is told of the agents: which are here, how each stands, and
//! whom the next message goes to.

use std::collections::HashMap;

use super::Chat;
use super::output::Output;
use crate::text::printable;
use crate::tui::{Agent, Who};

impl Chat<'_> {
    /// Has the screen show who is here, as it stands now.
    pub(super) fn shows(&self, screen: &Output<'_, '_>) {
        if let Some(live) = screen.live {
            live.stands(self.who());
        }
    }

    /// The number of each agent's colour: the one it had in the chat before, else
    /// the first that no other has.
    pub(super) fn colours(&self) -> HashMap<String, usize> {
        let mut colours = self.record.colours.clone();
        // ⚠ Whoever is first this time comes behind them: each has to get the same
        // whichever that is.
        let here = self.place.agents.iter().map(|(id, _)| id.as_str());
        let here = here.chain(std::iter::once(self.place.first));
        let seated = self.seats.iter().map(|seat| seat.id.as_str());
        let mut before: Vec<&str> = self.record.names.keys().map(String::as_str).collect();
        before.sort_unstable();
        for id in here.chain(seated).chain(before) {
            if !colours.contains_key(id) {
                let free = (0..).find(|colour| !colours.values().any(|had| had == colour));
                colours.insert(id.to_owned(), free.unwrap_or_default());
            }
        }
        colours
    }

    fn who(&self) -> Who {
        let next = self.goes.unwrap_or(self.current);
        let current = self.seat(next).ok().filter(|seat| !seat.stopped);
        let current = current.map_or(self.place.first, |seat| seat.id.as_str());
        let added = self.place.agents.iter();
        let mut ids: Vec<(&str, &str)> = added
            .map(|(id, name)| (id.as_str(), name.as_str()))
            .collect();
        let seated = self.seats.iter().map(|seat| seat.id.as_str());
        for id in std::iter::once(self.place.first).chain(seated) {
            if !ids.iter().any(|(known, _)| *known == id) {
                ids.push((id, id));
            }
        }
        let holder = self.folder.holder();
        let elsewhere = self.folder.is_elsewhere();
        let colours = self.colours();
        let mut agents: Vec<Agent> = Vec::new();
        for (id, name) in &ids {
            let seat = self
                .seats
                .iter()
                .find(|seat| seat.id == *id && !seat.stopped);
            let reviews = self.reviews(id);
            let known = self.record.names.get(*id);
            let models = seat.and_then(|seat| seat.models.as_ref());
            let modes = seat.and_then(|seat| seat.modes.as_ref());
            let chosen = |offer: &crate::acp::Offer| printable(offer.name(&offer.current));
            agents.push(Agent {
                id: (*id).to_owned(),
                name: match seat {
                    Some(seat) => seat.title.clone(),
                    // As it called itself when it was last here.
                    None => known.cloned().unwrap_or_else(|| printable(name)),
                },
                reached: printable(&self.reaching(id, None)),
                model: models.map(|(_, offer)| chosen(offer)),
                effort: seat.and_then(|seat| seat.effort.as_ref()).map(chosen),
                mode: modes.map(|modes| {
                    let of = |choice: &crate::acp::Choice| choice.id == modes.offer.current;
                    let place = modes.offer.choices.iter().position(of);
                    (place, chosen(&modes.offer))
                }),
                joined: seat.is_some(),
                // ⚠ While nobody holds the folder, whom the next message goes to
                // is who would.
                edits: match holder {
                    Some((of, reads)) => of == Some(*id) && !reads,
                    None => *id == current && !reviews && !elsewhere,
                },
                reviews,
                modes: modes.map_or_else(Vec::new, |modes| {
                    let choices = modes.offer.choices.iter();
                    let named = choices.map(|one| (one.id.clone(), printable(&one.name)));
                    named.collect()
                }),
                unsure: modes.is_some_and(|modes| !modes.is_confirmed()),
                colour: colours.get(*id).copied().unwrap_or_default(),
                twin: false,
            });
        }
        let known = self.record.names.iter();
        let mut gone: Vec<Agent> = known
            .filter(|(id, _)| !ids.iter().any(|(here, _)| here == id))
            .map(|(id, name)| Agent {
                id: id.clone(),
                name: name.clone(),
                reached: printable(id),
                colour: colours.get(id).copied().unwrap_or_default(),
                ..Agent::default()
            })
            .collect();
        gone.sort_by(|a, b| a.id.cmp(&b.id));
        // Two that call themselves the same are told apart, and two that ever did:
        // what they said then is signed so.
        let all = agents.iter().chain(&gone);
        let mut names: Vec<(String, String)> = all
            .map(|agent| (agent.id.clone(), agent.name.clone()))
            .collect();
        names.extend(self.record.called.iter().cloned());
        let twins = |id: &str| {
            let had = |id: &str, name: &str| names.iter().any(|(of, had)| of == id && had == name);
            names
                .iter()
                .any(|(other, name)| other != id && had(id, name))
        };
        for agent in agents.iter_mut().chain(&mut gone) {
            if twins(&agent.id) {
                agent.twin = true;
                agent.name = format!("{} ({})", agent.name, printable(&agent.id));
            }
        }
        Who {
            gone,
            folder: folder(self.place.cwd),
            next: ids.iter().position(|(id, _)| *id == current).unwrap_or(0),
            agents,
            begun: !self.record.entries.is_empty(),
        }
    }
}

/// `path` as a person would write it, behind a `~` where it is in their home.
fn folder(path: &std::path::Path) -> String {
    let home = std::env::home_dir().filter(|home| home.parent().is_some());
    let within = home.and_then(|home| path.strip_prefix(home).ok().map(ToOwned::to_owned));
    printable(&match within {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    })
}
