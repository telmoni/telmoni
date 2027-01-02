//! The agents in a chat, each with a session of its own: how one is started,
//! asked for something, and moved to.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::background::Beside;
use super::handoff::NOT_SENT;
use super::names::{Target, after_command, quits};
use super::options::{Modes, Wanted};
use super::output::Output;
use super::permission::turn_down;
use super::questions::{Astray, Leaving};
use super::replies::Messages;
use super::sessions::{Began, Filled};
use super::turn::Turn;
use super::usage::holding;
use super::{Chat, Event, INPUT_LOST, UPDATE};
use crate::acp::{
    GLANCE, Incoming, NO_SESSIONS, NOT_FOUND, Offer, Process, Protocol, Reopens, RpcError, Said,
    Session, SignIn, initialize, refused, text, unanswered,
};
use crate::text::printable;

/// How long an agent has to answer `initialize` and open a session.
const START_LIMIT: Duration = Duration::from_secs(120);

/// How long after an agent opened its session its word of its own commands,
/// which it sends then or not at all, is waited for.
const COMMANDS: Duration = Duration::from_secs(1);

/// How a session is opened.
const NEW_SESSION: &str = "session/new";

/// What is said of an agent the chat has moved to, with no message for it.
const CATCHES_UP: &str = "what it missed goes with your next message";

/// What a person at a terminal is told while their other agents are asked.
const ASKING: &str = "(asking your other agents what they offer)\n";

/// An agent the chat has started, and its session.
pub(super) struct Seat {
    pub(super) slot: usize,
    pub(super) id: String,
    /// Its name as it gives it, printable.
    pub(super) title: String,
    pub(super) version: String,
    pub(super) protocol: Protocol,
    pub(super) agent: Process,
    /// Its session, and what follows is of that one: another has its own.
    pub(super) session: Box<dyn Session>,
    /// Its models, when it offers a choice, and the id of the session option
    /// that holds them.
    pub(super) models: Option<(String, Offer)>,
    pub(super) modes: Option<Modes>,
    /// How hard its model is to think, where it offers a choice of that.
    pub(super) effort: Option<Offer>,
    /// The commands of its own it says a line may start with, each with
    /// what it says of it.
    pub(super) commands: Vec<(String, String)>,
    /// Until when its word of those is waited for: none once it has come.
    pub(super) commands_by: Option<Instant>,
    pub(super) standing: Standing,
    /// What it ran, to tell what of that goes on beside its turns.
    pub(super) beside: Beside,
    /// How its agent opens a session again, where it can.
    pub(super) reopens: Option<Reopens>,
    /// Whether its agent has said that there is no such session.
    pub(super) lost: bool,
    /// Whether its agent has stopped, and is there only until another goes on
    /// in its place: where none does the chat ends with it.
    pub(super) stopped: bool,
    /// Whether a turn of its was stopped as its session rested, with no word
    /// that the work on that message had begun: it may yet.
    pub(super) stop_owed: bool,
    /// Whether a message has gone to its session.
    pub(super) had_turn: bool,
    /// What it said since its last turn ended, which the record is yet to
    /// hold.
    pub(super) said_late: Messages,
}

/// How an agent's session stands to the chat.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Standing {
    /// How much of the record it has been told of, or wrote.
    pub(super) seen: Seen,
    /// What it may know as well: it was sent that in a turn that came to
    /// nothing, and nothing says what the session kept of it.
    pub(super) may: Seen,
    /// Whether the person has seen and passed what it is sent to catch up.
    pub(super) trusted: bool,
}

impl Standing {
    /// Whether it knows the entry `index`, or may.
    pub(super) fn has(&self, index: usize) -> bool {
        self.seen.knows(index) || self.may.knows(index)
    }

    /// How a session stands that stood so and was then sent all it would have
    /// `seen` with that, nothing saying what came of it: it is told it again, as
    /// it may not have it. ⚠ That is written anew, with what the person took out
    /// where they `changed` it: they never passed that.
    pub(super) fn unsure(mut self, seen: &Seen, changed: bool) -> Self {
        self.may.add(seen);
        self.trusted &= !changed;
        self
    }
}

/// The entries of the record a session knows: all of the first `through`, but
/// for those it was told `without`, and those after them that are its `own`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Seen {
    pub(super) through: usize,
    pub(super) own: Vec<usize>,
    /// What was kept from its agent as it was caught up: that is sent once it
    /// may have it.
    pub(super) without: Vec<usize>,
}

impl Seen {
    /// Keeps that it was told of the first `through`, `without` some of them.
    pub(super) fn caught_up(&mut self, through: usize, without: Vec<usize>) {
        self.through = self.through.max(through);
        self.without = without;
        self.own.retain(|&entry| entry >= self.through);
    }

    pub(super) fn spoke(&mut self, index: usize) {
        if index == self.through {
            self.through += 1;
        } else {
            // Something else was recorded between its prompt and its reply.
            self.own.push(index);
        }
    }

    /// Whether it knows the entry `index`.
    pub(super) fn knows(&self, index: usize) -> bool {
        let told = index < self.through && !self.without.contains(&index);
        told || self.own.contains(&index)
    }

    /// Adds all that `other` knows.
    pub(super) fn add(&mut self, other: &Self) {
        let through = self.through.max(other.through);
        let without = self.without.iter().chain(&other.without).copied();
        let without = without.filter(|&at| !self.knows(at) && !other.knows(at));
        let own = self.own.iter().chain(&other.own).copied();
        let own = own.filter(|&at| at >= through);
        // Each once.
        let [own, without]: [BTreeSet<usize>; 2] = [own.collect(), without.collect()];
        *self = Self {
            through,
            own: own.into_iter().collect(),
            without: without.into_iter().collect(),
        };
    }

    /// Whether the session was never told how the chat began.
    pub(super) fn nothing(&self) -> bool {
        self.through == 0
    }
}

impl Seat {
    /// Tells its agent to stop what it is at in its session.
    pub(super) fn stop(&mut self) {
        let session = json!({ "sessionId": **self.session.id() });
        self.agent.notify("session/cancel", session);
    }

    /// The commands `source` offers. ⚠ v2 gives each a type: of any other
    /// than a command, a line typed as one would not be.
    pub(super) fn commands_from(source: &Value) -> Vec<(String, String)> {
        source
            .get("availableCommands")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|command| command.get("type").is_none_or(|kind| kind == "command"))
            .filter_map(|command| {
                let about = text(command, "description").unwrap_or_default();
                Some((text(command, "name")?.to_owned(), about.to_owned()))
            })
            .collect()
    }

    /// Takes the session its agent has `opened`, which knows nothing yet.
    fn begin(&mut self, opened: &Value) -> Result<()> {
        let Some(session) = text(opened, "sessionId") else {
            bail!("the agent opened no session");
        };
        self.session = self.protocol.session(session);
        let options = opened.get("configOptions");
        self.models = options.and_then(|options| self.protocol.models(options));
        self.modes = Modes::said(self.protocol, opened);
        self.effort = options.and_then(|options| self.protocol.effort(options));
        (self.commands, self.commands_by) = if self.protocol.opens_whole() {
            (Seat::commands_from(opened), None)
        } else {
            (Vec::new(), Some(Instant::now() + COMMANDS))
        };
        self.standing = Standing::default();
        self.lost = false;
        Ok(())
    }

    /// The model it says it is on; none when it offers no choice of one.
    pub(super) fn model(&self) -> Option<&str> {
        let (_, offer) = self.models.as_ref()?;
        Some(&offer.current)
    }

    /// The mode it says it is in; none when it offers no choice of one.
    pub(super) fn mode(&self) -> Option<&str> {
        let modes = self.modes.as_ref()?;
        Some(&modes.offer.current)
    }

    /// Whether `message` is a command of its agent's own.
    pub(super) fn takes(&self, message: &str) -> bool {
        let given = |(name, _): &(String, String)| after_command(message, name).is_some();
        self.commands.iter().any(given)
    }

    /// Its name, and its model's when it says.
    pub(super) fn signed(&self) -> String {
        match &self.models {
            Some((_, offer)) => {
                format!("{} · {}", self.title, printable(offer.name(&offer.current)))
            }
            None => self.title.clone(),
        }
    }

    /// The line of a chat's record that says it is there, in its session.
    fn row(&self) -> Value {
        json!({
            "agent": self.id, "name": self.title, "version": self.version,
            "session": **self.session.id(),
        })
    }
}

/// Another of the person's agents, as the model list shows it.
#[derive(Debug)]
pub struct Other {
    pub id: String,
    pub name: String,
    /// What it said when asked, or why it could not be asked.
    pub said: Result<Said, String>,
}

impl Other {
    /// How it stands, in a word or two, and whether a chat with it can start.
    pub(super) fn standing(&self) -> (&'static str, bool) {
        if self
            .said
            .as_ref()
            .is_ok_and(|said| !said.capabilities.sessions)
        {
            return ("no session support", false);
        }
        match self.said.as_ref().map(|said| said.sign_in) {
            Ok(SignIn::SignedIn | SignIn::NotNeeded) => ("ready", true),
            Ok(SignIn::SignedOut) => ("signed out", false),
            Ok(SignIn::Unknown) => ("sign-in unknown", false),
            Err(_) => ("could not be asked", false),
        }
    }

    /// Whether it can be worked with, in a line: for one that is not signed
    /// in, the step that fixes it. A line reaches it `by` that name.
    pub(super) fn state(&self, by: &str) -> String {
        let by = printable(by);
        let name = printable(&self.name);
        let said = match &self.said {
            Ok(said) if !said.capabilities.sessions => {
                return format!("{name} does not support ACP sessions");
            }
            Ok(said) => said,
            Err(why) => return format!("{name} could not be asked: {}", printable(why)),
        };
        match said.sign_in {
            SignIn::SignedIn | SignIn::NotNeeded => {
                format!("{name} is ready: /{by} moves the chat to it")
            }
            SignIn::SignedOut => {
                let how = format!("Sign in to {name} to use these, with the agent's own program");
                match &said.sign_in_with {
                    Some(hint) => format!("{how}; it says: {}", printable(hint)),
                    None => how,
                }
            }
            SignIn::Unknown => {
                if (!said.capabilities.auth_status || said.sign_in_error.is_some())
                    && let Some(why) = said.sign_in_problem()
                {
                    return format!("{name} sign-in unknown, {why}: /{by} tries it");
                }
                format!("{name} does not say whether it is signed in: /{by} tries it")
            }
        }
    }
}

/// The agent a request waited on stopped before answering it.
#[derive(Debug)]
pub(super) struct Gone;

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the agent stopped before it began")
    }
}

impl std::error::Error for Gone {}

/// The wait for an answer was given up: it may yet come.
#[derive(Debug)]
pub(super) struct Unheard {
    request: u64,
    why: String,
    /// Whether the agent took too long: else the person did not wait.
    pub(super) late: bool,
}

impl std::fmt::Display for Unheard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.why)
    }
}

impl std::error::Error for Unheard {}

impl Chat<'_> {
    pub(super) fn seat(&self, slot: usize) -> Result<&Seat> {
        match self.seats.iter().find(|seat| seat.slot == slot) {
            Some(seat) => Ok(seat),
            None => bail!("no agent in slot {slot}"),
        }
    }

    pub(super) fn seat_mut(&mut self, slot: usize) -> Result<&mut Seat> {
        match self.seats.iter_mut().find(|seat| seat.slot == slot) {
            Some(seat) => Ok(seat),
            None => bail!("no agent in slot {slot}"),
        }
    }

    /// The slot of the agent `id`, when the chat has started it. ⚠ One that has
    /// stopped takes no message, and is started anew.
    pub(super) fn slot_of(&self, id: &str) -> Option<usize> {
        self.seats
            .iter()
            .find(|seat| seat.id == id && !seat.stopped)
            .map(|seat| seat.slot)
    }

    pub(super) fn agent(&mut self, slot: usize) -> Result<&mut Process> {
        Ok(&mut self.seat_mut(slot)?.agent)
    }

    /// The agent working now, signed with its model.
    pub(super) fn working(&self) -> String {
        self.seat(self.current)
            .map_or_default(|seat| match seat.stopped {
                true => format!("{}, which has stopped", seat.signed()),
                false => seat.signed(),
            })
    }

    /// The agent working now, with its mode where it has any.
    pub(super) fn here(&self) -> String {
        let Ok(seat) = self.seat(self.current) else {
            return String::new();
        };
        match (&seat.modes, seat.mode()) {
            (Some(modes), Some(mode)) => {
                // ⚠ It may still be in another, which can allow more.
                let sure = if modes.is_confirmed() {
                    ""
                } else {
                    " (not confirmed)"
                };
                let name = printable(modes.offer.name(mode));
                format!("{} in {name}{sure}", seat.signed())
            }
            _ => seat.signed(),
        }
    }

    /// Asks the person's other agents what they can do, and keeps it. False
    /// where an interrupt, or a word to leave, came first, which is said:
    /// the chat never waits for one that does not answer longer than they do.
    pub(super) fn ask_others(&mut self, screen: &mut Output<'_, '_>) -> Result<bool> {
        let mut known = self.place.agents.iter();
        if known.any(|(id, _)| id != self.place.first) {
            screen.hint(ASKING)?;
        }
        let (ask, enough) = (self.place.others, AtomicBool::new(false));
        let others = std::thread::scope(|scope| {
            let asking = scope.spawn(|| ask(&enough));
            while !asking.is_finished() {
                let leaves = match self.wait_event(screen, GLANCE) {
                    Ok(Event::Gone) => Some(Leaving::Now),
                    Ok(Event::Interrupt) => screen.interrupt()?.then_some(Leaving::Now),
                    Ok(Event::Typed(text, _)) if quits(&text) => Some(Leaving::Soon),
                    Ok(event) => {
                        self.deferred.push_back(event);
                        continue;
                    }
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                if !enough.swap(true, Ordering::Relaxed) {
                    screen.aside("(stopped asking; nothing was sent)")?;
                }
                if self.leaving.is_none() && leaves.is_some() {
                    self.leaving = leaves;
                    screen.aside("(the chat ends once they have stopped)")?;
                }
                if self.leaving.is_some() {
                    break;
                }
            }
            anyhow::Ok(asking.join().ok())
        })?;
        let heard = !enough.into_inner();
        if heard {
            self.looked = others;
        }
        Ok(heard)
    }

    /// Waits a moment for the agent in `slot`, its session just open, to
    /// tell of its commands, where it has not: what a line names may be one.
    pub(super) fn hear_commands(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
    ) -> Result<bool> {
        loop {
            self.hear_deferred(screen, false)?;
            let left = match self.seat(slot)?.commands_by {
                Some(by) => by.saturating_duration_since(Instant::now()),
                None => return Ok(true),
            };
            if left.is_zero() {
                return Ok(true);
            }
            match self.wait_event(screen, left) {
                Ok(Event::Gone) => {
                    self.leaving = Some(Leaving::Now);
                    return Ok(false);
                }
                Ok(Event::Interrupt) => {
                    screen.aside("(no longer waiting: nothing was sent)")?;
                    self.stop_wait(screen)?;
                    return Ok(false);
                }
                Ok(event) => self.deferred.push_back(event),
                Err(_) => return Ok(true),
            }
        }
    }

    /// Moves the chat to `target`, starting its agent if the chat has not,
    /// and sends it `message`, if there is one.
    pub(super) fn go(
        &mut self,
        screen: &mut Output<'_, '_>,
        target: &Target,
        message: &str,
        again: Option<usize>,
    ) -> Result<Option<Turn>> {
        let unsent = if message.is_empty() { "" } else { NOT_SENT };
        let Some(slot) = self.reach(screen, target, unsent)? else {
            return Ok(None);
        };
        self.astray = None;
        let moved = slot != self.current;
        // ⚠ Moved to before anything is sent: if the agent before it stops
        // now, the chat goes on here.
        self.select(slot);
        if !message.is_empty() {
            // By its id: it may have been named otherwise.
            let seat = self.seat(slot)?;
            let model = target.model.as_ref().and(seat.model()).map(str::to_owned);
            let turn = self.send(screen, message, model.as_deref(), moved, again, None)?;
            if turn.is_some() {
                self.may_have_asked();
            }
            return Ok(turn);
        }
        if moved {
            let now = self.working();
            screen.note(&format!("(now {now}; {CATCHES_UP})"))?;
        }
        Ok(None)
    }

    /// The slot of `target`'s agent, started if the chat has not and on its
    /// model where it names one: none where that cannot be, which is said
    /// with `unsent`, and the chat stays.
    pub(super) fn reach(
        &mut self,
        screen: &mut Output<'_, '_>,
        target: &Target,
        unsent: &str,
    ) -> Result<Option<usize>> {
        let slot = match self.slot_of(&target.id) {
            Some(slot) => slot,
            None => match self.seat_up(screen, target)? {
                Some(slot) => slot,
                None => return Ok(None),
            },
        };
        if let Some(model) = &target.model
            && !self.on_model(screen, slot, model)?
        {
            let wanted = self.called(target);
            if slot != self.current {
                self.stays(screen, unsent, wanted)?;
                return Ok(None);
            }
            // Which model it is still on has been said with why.
            if !unsent.is_empty() {
                screen.note(&format!("({unsent}still {})", self.working()))?;
            }
            self.strays(wanted, true);
            return Ok(None);
        }
        Ok(Some(slot))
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

    /// Goes back to the agent that last had a turn, if the chat had moved.
    pub(super) fn back(&mut self) {
        if let Some(before) = self.before.take() {
            self.current = before;
        }
    }

    /// Says `why` a move to `wanted` did not happen and who works on: what
    /// was typed behind it was for `wanted`.
    pub(super) fn stays(
        &mut self,
        screen: &mut Output<'_, '_>,
        why: &str,
        wanted: String,
    ) -> Result<()> {
        self.strays(wanted, false);
        screen.note(&format!("({why}still {})", self.working()))
    }

    /// Keeps that the chat did not move to `wanted`, a model or a mode of
    /// the agent working `here`, or another's.
    pub(super) fn strays(&mut self, wanted: String, here: bool) {
        self.astray = Some(Astray {
            wanted,
            here,
            since: Instant::now(),
        });
    }

    /// Starts `target`'s agent and opens a session with it; none when it
    /// cannot be, which is said, the agent working now staying.
    fn seat_up(&mut self, screen: &mut Output<'_, '_>, target: &Target) -> Result<Option<usize>> {
        let signed_out = |looked: &Option<Vec<Other>>| {
            let mut all = looked.iter().flatten();
            let found = all.find(|other| {
                let said = other.said.as_ref();
                other.id == target.id && said.is_ok_and(|said| said.sign_in == SignIn::SignedOut)
            });
            found.map(|other| other.state(&other.id))
        };
        if signed_out(&self.looked).is_some() {
            // They may have signed in since it was asked.
            if !self.ask_others(screen)? {
                self.strays(target.name.clone(), false);
                return Ok(None);
            }
        }
        if let Some(state) = signed_out(&self.looked) {
            screen.aside(&format!("({state}; nothing was sent)"))?;
            self.strays(target.name.clone(), false);
            return Ok(None);
        }
        let slot = self.next_slot;
        self.next_slot += 1;
        screen.aside(&format!("(starting {})", target.name))?;
        match self.seated(screen, None, slot, &target.id) {
            Ok((seat, began)) => {
                let (slot, title) = (seat.slot, seat.title.clone());
                self.seats.push(seat);
                if let Some(line) = how_begun(&title, &began) {
                    screen.aside(&line)?;
                }
                Ok(Some(slot))
            }
            Err(why) => {
                let why = printable(&format!("{why:#}"));
                let why = format!("{} could not be started: {why}; ", target.name);
                self.stays(screen, &why, target.name.clone())?;
                Ok(None)
            }
        }
    }

    /// Ends the agent in `slot` with all it started, and starts it once more in
    /// its place, on the model it was on: in the session it had here, where it
    /// can open that again. Where it cannot be started it has left the chat, as
    /// one that stopped by itself has.
    pub(super) fn restart(&mut self, screen: &mut Output<'_, '_>, slot: usize) -> Result<()> {
        let old = self.seat_mut(slot)?;
        old.agent.stop();
        let (id, title) = (old.id.clone(), old.title.clone());
        let model = old.model().map(str::to_owned);
        let new = self.next_slot;
        self.next_slot += 1;
        self.opened = slot != self.current || self.before.is_some_and(|old| self.seat(old).is_ok());
        let opened = self.seated(screen, None, new, &id);
        self.opened = true;
        let (seat, began) = match opened {
            Ok(seated) => seated,
            Err(_) if self.leaving.is_some() => return Ok(()),
            Err(why) => {
                let why = printable(&format!("{why:#}"));
                screen.aside(&format!("({title} could not be started again: {why})"))?;
                return self.closed(screen, &mut None, slot);
            }
        };
        self.gone(slot)?;
        screen.unwatches(&id);
        self.unheard.retain(|(of, _, _)| *of != slot);
        let new = seat.slot;
        for at in [Some(&mut self.current), self.before.as_mut()] {
            if let Some(at) = at.filter(|at| **at == slot) {
                *at = new;
            }
        }
        *self.seat_mut(slot)? = seat;
        let afresh = || format!("({title} starts afresh: {CATCHES_UP})");
        screen.aside(&how_begun(&title, &began).unwrap_or_else(afresh))?;
        let its = self.seat(new)?.model().map(str::to_owned);
        if let Some(model) = model.as_ref().filter(|model| its.as_ref() != Some(model)) {
            self.on_model(screen, new, model)?;
        }
        Ok(())
    }

    /// Opens a session with `agent`, started in `slot`, and says who it is and
    /// how it came to that: the one it had here where it can, else a new one.
    pub(super) fn open(
        &mut self,
        screen: &mut Output<'_, '_>,
        mut agent: Process,
        slot: usize,
        id: String,
    ) -> Result<(Seat, Began)> {
        let offered = (self.place.offered)(&id);
        let started = initialize(offered, |params| {
            self.answer(screen, &mut agent, slot, "initialize", params)
        })?;
        if !started.capabilities.sessions {
            bail!(NO_SESSIONS);
        }
        let protocol = started.protocol;
        let (began, again) = self.again(screen, &mut agent, slot, &id, &started)?;
        let (opened, standing, context) = match again {
            Some(again) => again,
            None => {
                let opened = self
                    .answer(
                        screen,
                        &mut agent,
                        slot,
                        NEW_SESSION,
                        new_session(self.place.cwd),
                    )?
                    .map_err(|why| refused(NEW_SESSION, &why))?;
                self.replaced(slot, protocol, &opened);
                // Sending a reopened chat's past is shown first, as any
                // hand-over is.
                let trusted = slot == 0 && self.record.entries.is_empty();
                let standing = Standing {
                    trusted,
                    ..Standing::default()
                };
                (opened, standing, Filled::default())
            }
        };
        let name = |key| text(&started.info, key);
        let mut seat = Seat {
            slot,
            protocol,
            title: printable(name("title").or(name("name")).unwrap_or("Agent")),
            version: printable(name("version").unwrap_or_default()),
            id,
            agent,
            session: protocol.session(""),
            models: None,
            modes: None,
            effort: None,
            commands: Vec::new(),
            commands_by: None,
            standing: Standing::default(),
            beside: Beside::at(self.place.cwd),
            reopens: started.capabilities.reopens(),
            lost: false,
            stopped: false,
            stop_owed: false,
            had_turn: false,
            said_late: Messages::default(),
        };
        seat.begin(&opened)?;
        seat.standing = standing;
        if began == Began::Again {
            self.resumes(&seat.id, &seat.title, context);
            seat.session.recalls(holding(context));
        } else {
            // ⚠ The new one can have the same name.
            self.let_go(&seat.id);
        }
        let mut row = seat.row();
        // Of those before it too, where the chat is older than that.
        let mut colours = self.colours();
        let known = |id: &String| *id == seat.id || self.record.names.contains_key(id);
        colours.retain(|id, _| known(id) && !self.record.colours.contains_key(id));
        if !colours.is_empty() {
            row["colours"] = json!(colours);
        }
        self.record.keep(&row);
        Ok((seat, began))
    }

    /// Drops what the agent in `slot` said of its commands and options in the
    /// session it has `opened` before it answered so, where that answer holds
    /// both, whole.
    pub(super) fn replaced(&mut self, slot: usize, protocol: Protocol, opened: &Value) {
        if !protocol.opens_whole() {
            return;
        }
        let session = text(opened, "sessionId");
        self.deferred.retain(|event| {
            !matches!(event,
                Event::Agent(from, Incoming::Notification { method, params })
                    if *from == slot && method == UPDATE
                        && text(params, "sessionId") == session
                        && matches!(text(&params["update"], "sessionUpdate"),
                            Some("available_commands_update" | "config_option_update")))
        });
    }

    /// Keeps that the session of the agent in `slot` is gone, where `result`,
    /// its answer to what was sent there, says so. ⚠ Only for what names
    /// nothing else that could be missing.
    pub(super) fn heed<T>(&mut self, slot: usize, result: &Result<T, RpcError>) {
        let gone = result.as_ref().is_err_and(|why| why.code == NOT_FOUND);
        if gone && let Ok(seat) = self.seat_mut(slot) {
            seat.lost = true;
            // At once: the chat can end before another is opened.
            let id = seat.id.clone();
            self.let_go(&id);
        }
    }

    /// Opens another session with each agent that has lost its own, once for
    /// each time it said so: no message gets through to it before. ⚠ As in a
    /// chat reopened, that one knows nothing, and starts on the agent's own
    /// model and mode: what was picked or allowed in the other was for that.
    pub(super) fn renew(&mut self, screen: &mut Output<'_, '_>) -> Result<()> {
        // A question that stands is of the session it was asked for; and none
        // is opened that nothing is left to send to.
        if self.pending.is_some() || self.input_closed && self.held.is_empty() {
            return Ok(());
        }
        while let Some(seat) = self.seats.iter_mut().find(|seat| seat.lost) {
            seat.lost = false;
            let (slot, title) = (seat.slot, seat.title.clone());
            screen.note(&format!("({title} lost its session: opening another)"))?;
            // Nothing of the one it lost goes on that anybody can hear of.
            self.gone(slot)?;
            screen.unwatches(&self.seat(slot)?.id.clone());
            let opened =
                match self.answer_in(screen, slot, NEW_SESSION, new_session(self.place.cwd)) {
                    Ok(Ok(opened)) => {
                        let protocol = self.seat(slot)?.protocol;
                        self.replaced(slot, protocol, &opened);
                        self.seat_mut(slot)?.begin(&opened)
                    }
                    Ok(Err(refusal)) => Err(refused(NEW_SESSION, &refusal)),
                    Err(_) if self.leaving.is_some() => return Ok(()),
                    Err(why) if why.is::<Gone>() => {
                        self.closed(screen, &mut None, slot)?;
                        continue;
                    }
                    Err(why) => Err(why),
                };
            if let Err(why) = opened {
                let why = printable(&format!("{why:#}"));
                screen.note(&format!("({title} could open none: {why})"))?;
                continue;
            }
            // What was asked of the other one and is yet to be answered.
            self.unheard.retain(|(of, _, _)| *of != slot);
            let row = self.seat(slot)?.row();
            self.record.keep(&row);
            if slot == self.current {
                let now = self.here();
                screen.note(&format!("(now {now}; {CATCHES_UP})"))?;
            }
        }
        Ok(())
    }

    /// Sends a request to `agent`, in `slot`, and waits for its answer. What
    /// an agent asks meanwhile is turned down, and what else comes kept for
    /// after, in order.
    pub(super) fn answer(
        &mut self,
        screen: &mut Output<'_, '_>,
        agent: &mut Process,
        slot: usize,
        method: &str,
        params: Value,
    ) -> Result<Result<Value, RpcError>> {
        let request = agent.request(method, params);
        let unheard = |why: String| Unheard {
            request,
            why,
            late: false,
        };
        let deadline = Instant::now() + START_LIMIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = match self.wait_event(screen, left) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => {
                    let why = unanswered(method, START_LIMIT);
                    let mut unheard = unheard(format!("{why:#}"));
                    unheard.late = true;
                    return Err(unheard.into());
                }
                Err(RecvTimeoutError::Disconnected) => bail!(INPUT_LOST),
            };
            match event {
                Event::Agent(from, Incoming::Response { id, result })
                    if from == slot && id == request =>
                {
                    return Ok(result);
                }
                Event::Agent(from, Incoming::Closed) if from == slot => return Err(Gone.into()),
                Event::Agent(from, Incoming::Request { id, method, .. }) => {
                    if from == slot {
                        turn_down(agent, &id, &method);
                    } else if let Ok(other) = self.agent(from) {
                        turn_down(other, &id, &method);
                    }
                }
                Event::Interrupt => {
                    if self.stop_wait(screen)? {
                        return Err(unheard("interrupted before it answered".to_owned()).into());
                    }
                }
                Event::Gone => {
                    self.leaving = Some(Leaving::Now);
                    return Err(unheard("the chat is ending".to_owned()).into());
                }
                // Once the chat is open, a person who leaves waits for no agent.
                Event::Typed(text, _)
                    if (self.opened || !self.seats.is_empty()) && quits(&text) =>
                {
                    self.leaving = Some(Leaving::Soon);
                    return Err(unheard("the chat is ending".to_owned()).into());
                }
                // ⚠ Behind what is already kept, and the input's end too.
                event => self.deferred.push_back(event),
            }
        }
    }

    /// [`Self::answer`], of the agent in `slot`.
    fn answer_in(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        method: &str,
        params: Value,
    ) -> Result<Result<Value, RpcError>> {
        let Some(at) = self.seats.iter().position(|seat| seat.slot == slot) else {
            bail!("no agent in slot {slot}");
        };
        let mut seat = self.seats.remove(at);
        let asked = self.answer(screen, &mut seat.agent, slot, method, params);
        // Back in its place, whatever came of it: it ends with the chat.
        self.seats.insert(at, seat);
        asked
    }

    /// Asks the agent in `slot` for `wanted`, and hears its answer before
    /// anything else is done: what comes next rests on it.
    pub(super) fn change(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        method: &str,
        params: Value,
        wanted: Wanted,
    ) -> Result<bool> {
        let asked = self.answer_in(screen, slot, method, params);
        // What was said before the answer comes before it.
        self.hear_deferred(screen, true)?;
        let accepted = matches!(asked, Ok(Ok(_)));
        match asked {
            Ok(result) => self.answered(screen, slot, &wanted, &result),
            Err(why) if why.is::<Gone>() => self.closed(screen, &mut None, slot),
            Err(why) => {
                let Unheard { request, why, .. } = why.downcast()?;
                let result = Err(RpcError::unanswered(&why));
                self.answered(screen, slot, &wanted, &result)?;
                self.unheard.push((slot, request, wanted));
                Ok(())
            }
        }?;
        Ok(accepted)
    }
}

/// What a person is told of how the session of the agent `title` began, where
/// it had one here before.
pub(super) fn how_begun(title: &str, began: &Began) -> Option<String> {
    match began {
        Began::New => None,
        Began::Again => Some(format!("({title} goes on in the session it had here)")),
        Began::Instead(why) => Some(format!(
            "({title} could not open the session it had here: {why}. It has a new one)"
        )),
        Began::Without => Some(format!(
            "({title} has a new session: what is kept from it is in the one it had here)"
        )),
    }
}

/// The parameters that open a session in `cwd`.
pub(super) fn new_session(cwd: &Path) -> Value {
    json!({ "cwd": cwd, "mcpServers": [] })
}
