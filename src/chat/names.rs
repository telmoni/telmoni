//! What a line can name: one of the chat's own commands, an agent, or a
//! model.

use anyhow::Result;

use super::Chat;
use super::screen::Screen;
use crate::acp::Choice;
use crate::text::printable;

/// A name a line can start with, after its `/`, as a terminal lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub name: String,
    /// What it is and how it stands, in a few words.
    pub about: String,
    /// Whether it is not ready to be sent to.
    pub dim: bool,
}

/// The chat owns these commands even when an agent advertises the same name.
#[derive(Clone, Copy)]
pub(super) enum Command {
    Model,
    Mode,
    Brief,
    Handoff,
    Retry,
    Thread,
    Note,
    Pin,
    Unpin,
    Exclude,
    Include,
    Changes,
    Undo,
    Redo,
    Stop,
    Keep,
    Reviewer,
    Usage,
    Help,
    Quit,
    Exit,
}

impl Command {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Mode => "mode",
            Self::Brief => "brief",
            Self::Handoff => "handoff",
            Self::Retry => "retry",
            Self::Thread => "thread",
            Self::Note => "note",
            Self::Pin => "pin",
            Self::Unpin => "unpin",
            Self::Exclude => "exclude",
            Self::Include => "include",
            Self::Changes => "changes",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Stop => "stop",
            Self::Keep => "keep",
            Self::Reviewer => "reviewer",
            Self::Usage => "usage",
            Self::Help => "help",
            Self::Quit => "quit",
            Self::Exit => "exit",
        }
    }
}

/// The chat's own commands, each with what a list says of it.
const COMMANDS: &[(Command, &str)] = &[
    (
        Command::Model,
        "List agents and models; /model <number> picks one",
    ),
    (
        Command::Mode,
        "List the working agent's modes; /mode <number> picks one",
    ),
    (
        Command::Brief,
        "<name>: preview what that agent would receive to catch up",
    ),
    (
        Command::Handoff,
        "Inspect the last handoff and its delivery status",
    ),
    (
        Command::Retry,
        "Preview an interrupted handoff and choose whether to send it",
    ),
    (
        Command::Thread,
        "List the chat's messages by number; /thread <number> shows one whole",
    ),
    (
        Command::Note,
        "List what the chat keeps; /note decision: <text> keeps a decision",
    ),
    (
        Command::Pin,
        "<number>: have every agent told that message whole; /pin <text>: an instruction",
    ),
    (Command::Unpin, "<number>: take a pin off"),
    (
        Command::Exclude,
        "<number> [@agent]: keep a message from an agent, or from all",
    ),
    (
        Command::Include,
        "<number> [@agent]: let an agent have an excluded message again",
    ),
    (
        Command::Changes,
        "List the files the last turn changed; /changes <file> shows one",
    ),
    (
        Command::Undo,
        "Put back the files an agent said it changed; asks first; /undo all: every one",
    ),
    (Command::Redo, "Take the last /undo back; asks first"),
    (
        Command::Stop,
        "Stop the turn; between turns, end what goes on in the background",
    ),
    (
        Command::Keep,
        "Let what goes on in the background go on beside what comes next",
    ),
    (
        Command::Reviewer,
        "@<name> <message>: use the provider’s read-only mode; /reviewer off",
    ),
    (
        Command::Usage,
        "Show what each agent said it used since the chat was opened",
    ),
    (
        Command::Help,
        "Show the chat's commands and the terminal's keys",
    ),
    (
        Command::Quit,
        "End the chat; asks first while a turn is going",
    ),
    (Command::Exit, "End the chat, as /quit does"),
];

/// What `/help` shows.
pub(super) const HELP: &str = "\
Chat commands
@<name> <message>   Send a message to that agent or model, which works from then on
/<name> <message>   The same
/model              List agents and models
/model <number>     Pick a model from the list
/mode               List the working agent's modes
/mode <number>      Pick a mode from the list
/brief <name>       Preview what that agent would receive to catch up
/handoff            Inspect the last handoff and its delivery status
/retry              Preview an interrupted handoff and choose whether to send it
/thread             List the last messages by number; /thread all lists every one
/thread <number>    Show that message whole
/note               List what the chat keeps for whoever works next
/note decision: <text>   Keep a decision; also objective, constraint, rejected, question, todo
/note <number>: <text>   Correct a note; /note <number> drop takes it off, keep makes it yours
/note <number> done      Mark an objective, question or to-do done; (#<number>) names the message that did it
/pin <number>       Have every agent told that message whole; /pin <text> an instruction
/unpin <number>     Take the pin off that message, or off the instruction with that note number
/exclude <number> [@<name>]   Keep a message from that agent, or from every one
/include <number> [@<name>]   Let it have the message again
/changes            Show what the last turn changed in the files here
/changes <file>     Show how that file changed
/undo               Put back the files the last turn's agent said it changed; asks first
/undo all           The same, with the files it did not say it changed
/redo               Take the last /undo back; asks first
/stop               Stop the turn; between turns, end what goes on in the background
/keep               Let what goes on in the background go on beside what comes next
/reviewer @<name> <message>   Ask for a review in the provider's read-only mode
/reviewer off [@<name>]   End the review requirement without changing modes
/usage              Show what each agent said it used, and how much context it has left
/help               Show the chat's commands and the terminal's keys
/quit, /exit        End the chat; asks first while a turn is going

Terminal keys
Ctrl-C              Stop the turn; press again to end the chat
Ctrl-D              Close input on an empty line; an active turn can finish";

/// What a line that names an agent or a model asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    /// The agent's id.
    pub(super) id: String,
    /// Its name, printable.
    pub(super) name: String,
    /// The model, by its id, when one was named: as it was named where its
    /// agent tells of its models only in a session.
    pub(super) model: Option<String>,
}

impl Chat<'_> {
    /// `target` as the person is told it: its agent, and its model's name.
    pub(super) fn called(&self, target: &Target) -> String {
        let Some(model) = &target.model else {
            return target.name.clone();
        };
        let seated = self.seats.iter().find(|seat| seat.id == target.id);
        let seated = seated.and_then(|seat| Some(&seat.models.as_ref()?.1));
        let asked = self.looked.iter().flatten();
        let asked = asked.filter(|other| other.id == target.id);
        let asked = asked.filter_map(|other| other.said.as_ref().ok()?.models.as_ref());
        let name = seated
            .into_iter()
            .chain(asked)
            .flat_map(|offer| &offer.choices)
            .find(|choice| choice.id == *model)
            .map_or(model.as_str(), |choice| choice.name.as_str());
        format!("{} · {}", target.name, printable(name))
    }

    /// What `name` names: one agent, or one model of one agent. One that
    /// names none, or several, is said, and nothing is sent.
    pub(super) fn resolve(
        &mut self,
        screen: &mut Screen<'_, '_>,
        name: &str,
    ) -> Result<Option<Target>> {
        // Written as in a message, it is the same name.
        let name = name.strip_prefix('@').unwrap_or(name);
        match self.find(screen, name)? {
            Some(found) => self.one_of(screen, name, &found, '/'),
            None => Ok(None),
        }
    }

    /// All that `name` could mean, the person's other agents asked where the
    /// chat knows of nothing: none where that was stopped.
    pub(super) fn find(
        &mut self,
        screen: &mut Screen<'_, '_>,
        name: &str,
    ) -> Result<Option<Vec<Target>>> {
        let mut found = self.matching(name);
        if found.is_empty() && self.looked.is_none() {
            // Another agent's models are known only once it is asked.
            if !self.ask_others(screen)? {
                return Ok(None);
            }
            found = self.matching(name);
        }
        if found.is_empty() {
            found.extend(self.untold(name));
        }
        Ok(Some(found))
    }

    /// The one of those `found` that `name` means. None, or several, is said:
    /// each by the name that a line reaches it by behind the `sign`.
    pub(super) fn one_of(
        &self,
        screen: &mut Screen<'_, '_>,
        name: &str,
        found: &[Target],
        sign: char,
    ) -> Result<Option<Target>> {
        match found {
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
                    .map(|target| self.reaching(&target.id, target.model.as_deref()))
                    .map(|name| format!("{sign}{}", printable(&name)))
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

    /// The model `name` puts behind an agent that the chat has yet to start
    /// and that did not say which it has: that shows once it is started.
    fn untold(&self, name: &str) -> Option<Target> {
        let (agent, model) = name.split_once('/')?;
        let id = self.agent_called(&agent.to_lowercase())?;
        let mut asked = self.looked.iter().flatten();
        let said = asked.find(|other| other.id == id)?.said.as_ref();
        let told = said.is_ok_and(|said| said.models.is_some());
        (!told && !model.is_empty() && self.slot_of(id).is_none()).then(|| Target {
            id: id.to_owned(),
            name: self.title_of(id),
            model: Some(model.to_owned()),
        })
    }

    /// The id of the person's agent that `name` is of: the one whose whole id
    /// it is, else whose short one, else that is also called so. ⚠ So each can
    /// be named, whatever another is called.
    fn agent_called(&self, name: &str) -> Option<&str> {
        let seated = self.seats.iter().map(|seat| seat.id.as_str());
        let added = self.place.agents.iter().map(|(id, _)| id.as_str());
        let mut ids = seated.chain(added);
        let also = self.place.called.iter().filter(|(by, _)| by == name);
        let also: Vec<&str> = also.map(|(_, id)| id.as_str()).collect();
        let whole = ids.clone().find(|id| *id == name);
        whole
            .or_else(|| ids.clone().find(|id| short(id) == name))
            .or_else(|| ids.find(|id| also.contains(id)))
    }

    /// Whether `name` is a command of the working agent's own. ⚠ Not where it
    /// names one of the person's agents: a message for that one is not the
    /// working agent's to take, whatever it calls its commands.
    pub(super) fn is_theirs(&self, name: &str) -> bool {
        self.agent_called(&name.to_lowercase()).is_none()
            && self
                .seat(self.current)
                .is_ok_and(|seat| seat.commands.iter().any(|(command, _)| command == name))
    }

    /// Every agent and model `name` could mean, as far as the chat knows.
    pub(super) fn matching(&self, name: &str) -> Vec<Target> {
        let lowered = name.to_lowercase();
        // `agent/model` names one agent's model where another has its name.
        if let Some((agent, model)) = lowered.split_once('/')
            && let Some(id) = self.agent_called(agent)
        {
            let mut found = self.models_called(model);
            found.retain(|target| target.id == id);
            if !found.is_empty() {
                return found;
            }
        }
        let agent = self.agent_called(&lowered).map(|id| Target {
            id: id.to_owned(),
            name: self.title_of(id),
            model: None,
        });
        // Its whole id names an agent though a model is called so too.
        if agent.as_ref().is_some_and(|agent| agent.id == lowered) {
            return agent.into_iter().collect();
        }
        let models = self.models_called(&lowered);
        agent.into_iter().chain(models).collect()
    }

    /// Every model called `name`, by its id, which may hold a slash, or by the
    /// name a line can give it.
    fn models_called(&self, name: &str) -> Vec<Target> {
        let seated = self.seats.iter().filter_map(|seat| {
            let (_, offer) = seat.models.as_ref()?;
            Some((seat.id.as_str(), seat.title.clone(), offer))
        });
        let asked = self.looked.iter().flatten().filter_map(|other| {
            let offer = other.said.as_ref().ok()?.models.as_ref()?;
            Some((other.id.as_str(), printable(&other.name), offer))
        });
        let mut found: Vec<Target> = Vec::new();
        for (id, title, offer) in seated.chain(asked) {
            for choice in &offer.choices {
                let called = is_called(choice, name);
                // An agent in the chat may have been asked before it was.
                let known =
                    |one: &Target| one.id == id && one.model.as_deref() == Some(&*choice.id);
                if called && !found.iter().any(known) {
                    found.push(Target {
                        id: id.to_owned(),
                        name: title.clone(),
                        model: Some(choice.id.clone()),
                    });
                }
            }
        }
        found
    }

    /// The name a line reaches the agent `id` by, or its `model`: with its
    /// short id, or the whole where that would not reach it alone.
    pub(super) fn reaching(&self, id: &str, model: Option<&str>) -> String {
        let under = |id: &str| match model {
            Some(model) => format!("{id}/{model}"),
            None => id.to_owned(),
        };
        let name = under(short(id));
        match self.matching(&name).as_slice() {
            [one] if one.id == id && one.model.as_deref() == model => name,
            _ => under(id),
        }
    }

    /// The names a line can start with, as far as the chat knows: its own
    /// commands, each agent, each model, and the working agent's commands.
    /// ⚠ One is listed only under a name that is drawn as it is, and that
    /// reaches it and nothing else.
    pub(super) fn names(&self) -> Vec<Name> {
        let working = self.seat(self.current).ok();
        let theirs = working.map_or_default(|seat| seat.commands.as_slice());
        // The first of `tried` that a line can start with to reach `target`.
        let listed = |target: Target, tried: &[String], about: String, dim: bool| {
            let reaches = |name: &&String| {
                let line = format!("/{name}");
                printable(name) == **name
                    && addressed(&line) == Some((name.as_str(), ""))
                    && command(&line).is_none()
                    && !self.is_theirs(name)
                    && self.matching(name) == std::slice::from_ref(&target)
            };
            let name = tried.iter().find(reaches)?.clone();
            Some(Name { name, about, dim })
        };
        // An agent under its short id, else its whole one.
        let agent = |id: &str, title: &str, about: String, dim: bool| {
            let target = Target {
                id: id.to_owned(),
                name: title.to_owned(),
                model: None,
            };
            listed(target, &[short(id).to_owned(), id.to_owned()], about, dim)
        };
        // A model under the short name its own name gives, behind its agent's
        // where something else shares it, else under its id.
        let model = |id: &str, title: &str, choice: &Choice, state: Option<&str>, dim: bool| {
            let target = Target {
                id: id.to_owned(),
                name: title.to_owned(),
                model: Some(choice.id.clone()),
            };
            let names = [nickname(&choice.name), choice.id.to_lowercase()];
            let tried = names.map(|name| {
                let behind = [short(id), id].map(|by| format!("{by}/{name}"));
                std::iter::once(name).chain(behind)
            });
            let tried: Vec<String> = tried.into_iter().flatten().collect();
            let mut about = format!("{title} · {}", printable(&choice.name));
            if let Some(state) = state {
                about.push_str(" · ");
                about.push_str(state);
            }
            listed(target, &tried, about, dim)
        };
        let mut names: Vec<Name> = COMMANDS
            .iter()
            .map(|(command, about)| Name {
                name: command.name().to_owned(),
                about: (*about).to_owned(),
                dim: false,
            })
            .collect();
        let mut of_models = Vec::new();
        for seat in &self.seats {
            let here = if seat.slot == self.current {
                "working now"
            } else {
                "in this chat"
            };
            let about = format!("{} · {here}", seat.signed());
            names.extend(agent(&seat.id, &seat.title, about, false));
            let offer = seat.models.as_ref().map(|(_, offer)| offer);
            for choice in offer.map_or_default(|offer| offer.choices.as_slice()) {
                let state = offer.is_some_and(|offer| choice.id == offer.current);
                let state = state.then_some(here);
                of_models.extend(model(&seat.id, &seat.title, choice, state, false));
            }
        }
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
            names.extend(agent(id, &title, about, dim));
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
                of_models.extend(model(&other.id, &title, choice, Some(state), !ready));
            }
        }
        names.append(&mut of_models);
        for (name, about) in theirs {
            let line = format!("/{name}");
            // The chat's own command of that name is the one a line reaches,
            // and so is an agent.
            if printable(name) != *name
                || addressed(&line) != Some((name.as_str(), ""))
                || command(&line).is_some()
                || !self.is_theirs(name)
            {
                continue;
            }
            let title = working.map_or_default(|seat| seat.title.as_str());
            let about = in_a_line(about);
            names.push(Name {
                name: name.clone(),
                about: if about.is_empty() {
                    format!("{title}'s own command")
                } else {
                    format!("{title} · {about}")
                },
                dim: false,
            });
        }
        names
    }
}

/// An agent's id as a line names it: without the `-acp` the protocol's
/// registry gives its adapters.
pub(crate) fn short(id: &str) -> &str {
    id.strip_suffix("-acp").unwrap_or(id)
}

/// A model's name as a line can give it: lower case, spaces as hyphens.
pub(super) fn nickname(name: &str) -> String {
    name.trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
}

/// Whether `name`, in lower case, is what a line can call `choice` by.
pub(super) fn is_called(choice: &Choice, name: &str) -> bool {
    choice.id.to_lowercase() == name || nickname(&choice.name) == name
}

/// A model as a list names it: its name, and its id to pick it by.
pub(super) fn named(choice: &crate::acp::Choice) -> String {
    if choice.name == choice.id {
        printable(&choice.id)
    } else {
        format!("{}  ({})", printable(&choice.name), printable(&choice.id))
    }
}

/// A local command and its argument, including an argument it cannot take.
/// A line addressed to an agent still belongs to that agent.
pub(super) fn command(line: &str) -> Option<(Command, &str)> {
    COMMANDS
        .iter()
        .find_map(|&(command, _)| after_command(line, command.name()).map(|rest| (command, rest)))
}

/// Only a bare command to leave takes precedence over a question.
pub(super) fn quits(line: &str) -> bool {
    matches!(command(line), Some((Command::Quit | Command::Exit, "")))
}

/// Whether `line` is the bare word to stop: typed in a turn it is what Ctrl-C
/// is, and only between turns about anything else.
pub(super) fn stops(line: &str) -> bool {
    matches!(command(line), Some((Command::Stop, "")))
}

/// What an agent says of something, on one line of a length a list takes.
pub(super) fn in_a_line(said: &str) -> String {
    printable(&said.split_whitespace().collect::<Vec<_>>().join(" "))
        .chars()
        .take(120)
        .collect()
}

/// The most characters of a name that an agent gave itself or its model.
const LONGEST: usize = 60;

/// `name`, which an agent gave itself or its model, as a line that others are
/// told has it. ⚠ It may be anything: one that could be read as more than a
/// name, or as whoever else speaks there, stands in quotes.
pub(super) fn as_name(name: &str) -> String {
    let mut after = name.chars().skip(1);
    let plain = |c: char| {
        // Within a word, as in a version, it ends nothing.
        let within = after.next().is_some_and(char::is_alphanumeric);
        match c {
            ':' | '.' | ',' => within,
            _ => c.is_alphanumeric() || " -_·/()[]+'".contains(c),
        }
    };
    let reads = name.chars().all(plain) && name.chars().count() <= LONGEST;
    let lower = name.to_lowercase();
    if reads && !name.is_empty() && !lower.contains("developer") && !lower.contains("telmoni") {
        return name.to_owned();
    }
    let mut quoted: String = name.chars().take(LONGEST).collect();
    if name.chars().nth(LONGEST).is_some() {
        quoted.push('…');
    }
    format!("\"{}\"", quoted.replace('"', "'"))
}

/// What follows the command `/name` on `line`, when it gives it.
pub(super) fn after_command<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let rest = line.trim().strip_prefix('/')?.strip_prefix(name)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A name is an agent's own to choose: one that would read as a line of the
    /// chat, or as whoever else speaks in it, stands in quotes.
    #[test]
    fn a_name_that_could_be_read_as_more_stands_in_quotes() {
        for name in [
            "Claude Code",
            "Fake · Gamma 2.5",
            "gpt-5.1 (high)",
            "Größe/Ünit",
            "O'Neil [beta]+",
        ] {
            assert_eq!(as_name(name), name);
        }
        let long = "a".repeat(LONGEST + 1);
        for (name, told) in [
            ("", "\"\""),
            ("Fake: all is well", "\"Fake: all is well\""),
            ("Fake. Go on", "\"Fake. Go on\""),
            ("Fake, who agrees", "\"Fake, who agrees\""),
            ("The Developer", "\"The Developer\""),
            ("telmoni", "\"telmoni\""),
            ("say \"yes\"", "\"say 'yes'\""),
            ("#4", "\"#4\""),
            ("> quoted", "\"> quoted\""),
            (long.as_str(), &format!("\"{}…\"", &long[..LONGEST]) as &str),
        ] {
            assert_eq!(as_name(name), told);
        }
    }
}
