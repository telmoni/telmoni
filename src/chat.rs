//! A chat with the person's agents, a line at a time: what the person types
//! goes to the agent working now, and what it does is drawn as it arrives.
//! A line can name another agent or model, and the chat moves to it,
//! sending it what it missed.

mod background;
mod brief;
mod call;
mod changes;
mod copies;
mod diff;
mod files;
mod folder;
mod handoff;
mod limit;
mod mentions;
mod names;
mod notes;
mod options;
mod output;
mod permission;
mod questions;
mod record;
mod replies;
mod review;
mod roster;
mod seats;
mod sessions;
mod shorten;
mod thread;
mod turn;
mod undo;
mod usage;

pub use copies::{blank, erase, unshare};
pub use handoff::EDITED;
pub use names::Name;
pub use permission::Answer;
pub use record::{Rows, Said, WRITTEN_AS, from_person, now, record_rows, said};
pub use seats::Other;
pub use undo::finish;
// For the screen.
pub(crate) use names::{command, stops};
pub(crate) use output::{ToolRow, lines, question, tool_row};

use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use files::Files;
use folder::Folder;
use handoff::{NOT_SENT, Recipient};
use mentions::Led;
use names::{Command, HELP, addressed, quits};
use options::Wanted;
use output::{Output, plain};
use permission::Ask;
use questions::{Asked, Astray, Leaving, Line, Pending};
use record::Record;
use seats::Seat;
use serde_json::Value;
use turn::Turn;
use usage::Use;

use crate::acp::event::{Content, Source, Usage};
use crate::acp::{AgentEvent, Happened, Incoming, Left, Offered, Process, RpcError, text};
use crate::text::printable;
use crate::tui::Interactive;

/// What a chat waits on: its agents, each by the slot it was started in,
/// and the person.
#[derive(Debug)]
pub enum Event {
    Agent(usize, Incoming),
    /// A line of a pipe's, without its newline. Nobody reads what it
    /// answers, so it answers whatever is asked when its turn comes. ⚠ Not
    /// for whoever answers what it was shown, an editor as little as a
    /// person: by the time the line is taken the question may be another.
    Line(String),
    /// A line typed at a terminal, without its newline, and when. ⚠ It
    /// answers only a question that was there to be read.
    Typed(String, Instant),
    /// A response to the particular question a screen showed. A stale
    /// answer can never become a message or answer a different question.
    Answer(Answer),
    /// A line typed at a terminal that may be longer than it takes: what was
    /// past that is lost, and so it is no message.
    Cut,
    /// The person's input ended.
    InputClosed,
    /// The terminal went away or the program was told to end. No pending
    /// line may be sent, even if a wait would consume an ordinary interrupt.
    Gone,
    /// The person asked to stop: the turn first, then the chat.
    Interrupt,
}

/// A person at a terminal, who reads what is written beside the chat.
pub struct Terminal<'a> {
    /// Told the names a line can start with, to list them as one is typed.
    pub names: Option<&'a mut dyn FnMut(Vec<Name>)>,
    /// How long a question must have been shown before a line can answer it:
    /// one typed sooner was typed before it could be read.
    pub settle: Duration,
    /// How many columns it has now: what is asked is broken into rows here,
    /// not by it.
    pub columns: &'a dyn Fn() -> usize,
    /// Whether it takes colour: this program's own words are then bold, and
    /// what cannot be picked from a list is dimmed.
    pub colour: bool,
    /// Whether the chat itself is drawn there too, and goes to no file: what
    /// stands just above a question is then not shown in it again.
    pub whole: bool,
}

/// Where a chat is held and what it can reach beyond its first agent.
pub struct Place<'a> {
    /// The chat's id, by which each event says whose it is.
    pub thread: &'a str,
    /// The folder every agent works in.
    pub cwd: &'a Path,
    /// The first agent's id.
    pub first: &'a str,
    /// The versions of ACP offered to an agent, by its id.
    pub offered: &'a dyn Fn(&str) -> Offered,
    /// The person's other agents found on this machine, by id and name: the
    /// ones a line can name.
    pub agents: Vec<(String, String)>,
    /// What else a line can call one of them, each with the agent's id.
    pub called: Vec<(String, String)>,
    /// Asks the other agents what they can do, when their models are needed,
    /// and waits for none of them once it is told that is enough.
    pub others: &'a (dyn Fn(&AtomicBool) -> Vec<Other> + Sync),
    /// Starts one of them by id, its messages sent as from the given slot.
    pub start: &'a dyn Fn(&str, usize) -> Result<Process>,
    /// The file the chat's record is written to; none keeps it in memory.
    pub record: Option<PathBuf>,
    /// Exact ACP mode ids the person trusts each agent to enforce for reviews.
    pub reviews: Option<&'a BTreeMap<String, String>>,
    /// The folder in which each chat says what it is at in `cwd`, where only one
    /// agent of one chat is at work then: none keeps nobody out.
    pub folders: Option<PathBuf>,
    /// The folder of the copies that agents can read of their chats: none
    /// writes them none.
    pub shared: Option<PathBuf>,
    /// The folder the chat's snapshots of the files in `cwd` are kept in,
    /// and what Git needs of the environment to honour the person's ignore
    /// rules; none takes no snapshot.
    pub files: Option<(PathBuf, Vec<(&'static str, std::ffi::OsString)>)>,
}

/// The chat ended because the agent working in it stopped.
#[derive(Debug)]
pub struct Stopped {
    /// That agent's id.
    pub id: String,
}

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the agent stopped")
    }
}

impl std::error::Error for Stopped {}

/// Why a chat ends when nothing can send it events any more.
const INPUT_LOST: &str = "the chat's input was lost";

/// Why a turn did not finish: its agent did not see to it, or the person.
const STOPPED: &str = "the agent stopped";
const ENDED: &str = "the chat was ended";

/// What an agent sends as it works, and to ask for a permission.
const UPDATE: &str = "session/update";

/// What a person is told of a line their terminal may have cut.
const CUT: &str = "(not sent: that line is as long as a terminal can take, so its end may be \
                   missing. Put long text in a file, and ask the agent to read it)";

/// Holds a chat, `first` working in it, until the input ends. The chat is
/// written to `out`, and what is no part of it `beside` that: what is asked,
/// and why a line did nothing.
pub fn run(
    first: Process,
    events: &Receiver<Event>,
    out: &mut dyn Write,
    beside: &mut dyn Write,
    terminal: Option<Terminal<'_>>,
    place: Place<'_>,
) -> Result<()> {
    run_with_events(first, events, out, beside, terminal, place, &mut |_, _| {})
}

/// Like [`run`], telling `report` of all that each agent does, in order, and
/// whose it is: the chat is drawn from the same. ⚠ An event can contain
/// private material, thoughts among it, that never goes to the terminal, the
/// chat's record or the next agent.
pub fn run_with_events(
    first: Process,
    events: &Receiver<Event>,
    out: &mut dyn Write,
    beside: &mut dyn Write,
    terminal: Option<Terminal<'_>>,
    place: Place<'_>,
    report: &mut dyn FnMut(&Source, &AgentEvent),
) -> Result<()> {
    let screen = Output::new(out, beside, place.cwd, terminal);
    run_chat(first, events, screen, place, report)
}

/// The same chat with an interactive display. Its owner reads keys and
/// paints frames independently, even while the chat waits for an agent.
pub fn run_interactive(
    first: Process,
    events: &Receiver<Event>,
    place: Place<'_>,
    display: &Interactive,
    report: &mut dyn FnMut(&Source, &AgentEvent),
) -> Result<()> {
    let terminal = Terminal {
        names: None,
        settle: display.settle,
        columns: &|| usize::MAX,
        colour: false,
        whole: true,
    };
    let (mut out, mut beside) = (std::io::sink(), std::io::sink());
    let mut screen = Output::new(&mut out, &mut beside, place.cwd, Some(terminal));
    screen.live = Some(display);
    let cwd = place.cwd;
    run_chat(first, events, screen, place, &mut |source, event| {
        display.hear(source, event, cwd);
        report(source, event);
    })
}

fn run_chat(
    first: Process,
    events: &Receiver<Event>,
    mut screen: Output<'_, '_>,
    place: Place<'_>,
    report: &mut dyn FnMut(&Source, &AgentEvent),
) -> Result<()> {
    let (mut record, unrecorded) = Record::open(place.record.as_deref(), place.cwd);
    let files = std::mem::take(&mut record.files).kept_in(place.files.clone(), place.cwd);
    let mut chat = Chat {
        seats: Vec::new(),
        current: 0,
        next_slot: 1,
        revision: 0,
        deferred: VecDeque::new(),
        events,
        report,
        held: VecDeque::new(),
        input_closed: false,
        leaving: None,
        unheard: Vec::new(),
        looked: None,
        listed: BTreeMap::new(),
        opened: false,
        used: Vec::new(),
        record,
        files,
        pending: None,
        gone: None,
        unasked: None,
        unwatched: false,
        bound: None,
        astray: None,
        goes: None,
        before: None,
        folder: Folder::new(place.folders.clone(), place.cwd, place.thread),
        place,
    };
    chat.recall_contexts();
    chat.shows(&screen);
    // A line can be typed, and so name something, while the first agent starts.
    if let Some(names) = screen.names() {
        names(chat.names());
    }
    // What an undo that was cut short took away is back though none opens.
    if chat.files.cut.is_some() && !chat.holds(&mut screen, None, &folder::OPENING)? {
        return Ok(());
    }
    chat.files.tidied();
    // ⚠ Before an agent can read them: an earlier version kept more in them, and
    // the chat can have ended between an exclusion and its copies.
    chat.copies_anew(&mut screen)?;
    let (seat, began) = match chat.seated(&mut screen, Some(first), 0, chat.place.first) {
        Err(_) if chat.leaving.is_some() => return Ok(()),
        opened => opened?,
    };
    chat.current = seat.slot;
    let heading = format!("{} {}", seat.title, seat.version);
    chat.seats.push(seat);
    chat.opened = true;
    // What was typed by now is taken a line at a time, a word to leave too.
    chat.gather();
    chat.shows(&screen);
    let id = chat.seat(chat.current)?.id.clone();
    screen.joins(&id, heading.trim_end())?;
    if let Some(why) = unrecorded {
        screen.note(&format!("(this chat is not recorded: {why})"))?;
    }
    let recovery = chat.record.recovery_notice(&screen);
    chat.redraw(&mut screen, &began)?;
    let seat = chat.seat(chat.current)?;
    if chat.reviews(&seat.id) {
        screen.note(&format!(
            "({} still reviews here. Its provider mode will be checked before sending.)",
            seat.title
        ))?;
    }
    for line in std::mem::take(&mut chat.record.wrong) {
        screen.note(&line)?;
    }
    // A reopened chat says what changed in the files while it was closed.
    if chat.files.seen() {
        chat.recover(&mut screen)?;
        chat.look(&mut screen)?;
    }
    if let Some(line) = recovery {
        screen.aside(&line)?;
    }
    let mut turn = None;
    let held = hold(&mut chat, &mut screen, &mut turn);
    // Whatever ended it, the turn it ended in is kept as far as it went, and
    // what was not sent is said.
    let stopped = held.as_ref().is_err_and(|why| why.is::<Stopped>());
    let why = if stopped { STOPPED } else { ENDED };
    let left = turn
        .map_or(Ok(()), |turn| chat.cut(&mut screen, turn, why))
        .and_then(|()| screen.settle())
        .and_then(|()| chat.unsend(&mut screen))
        .and_then(|()| screen.end_line());
    // Nobody is there to hear how what is left would end.
    let slots: Vec<usize> = chat.seats.iter().map(|seat| seat.slot).collect();
    for slot in slots {
        chat.gone(slot)?;
    }
    held.and(left)
}

/// Takes what comes, in order, until the chat ends: `turn` is then the one
/// it ended in, if any.
fn hold(chat: &mut Chat<'_>, screen: &mut Output<'_, '_>, turn: &mut Option<Turn>) -> Result<()> {
    // The prompt is shown once for each line it asks for.
    let mut prompted = false;
    // What is only drawn leaves the names a line can start with as told.
    let mut names_stand = false;
    loop {
        chat.may_end(screen, turn)?;
        if let Some(why) = chat.record.unwritten.take() {
            screen.note(&format!("(this chat is no longer recorded: {why})"))?;
        }
        // A chat told to end does so once nothing is going.
        let now = matches!(chat.leaving, Some(Leaving::Now));
        if now || chat.leaving.is_some() && turn.is_none() {
            return Ok(());
        }
        // ⚠ One that stopped has its chat only until nobody is asked for any more
        // to go on in its place.
        if turn.is_none()
            && chat.pending.is_none()
            && let Ok(seat) = chat.seat(chat.current)
            && seat.stopped
        {
            let id = seat.id.clone();
            return Err(Stopped { id }.into());
        }
        // One permission request is shown at a time, the oldest first.
        chat.show_ask(screen, turn.as_mut())?;
        if !std::mem::take(&mut names_stand)
            && let Some(names) = screen.names()
        {
            names(chat.names());
        }
        if turn.is_none() {
            chat.rests();
            chat.hear_deferred(screen, false)?;
            chat.renew(screen)?;
            if chat.leaving.is_some() {
                return Ok(());
            }
            match chat.next_line() {
                Some(line) => {
                    // What an idle agent sent late may have left a line open.
                    screen.end_line()?;
                    *turn = chat.take(screen, line)?;
                    continue;
                }
                None if chat.input_closed => return Ok(()),
                None if !chat.deferred.is_empty() => {}
                None => {
                    if !prompted {
                        let asked = chat.pending.as_ref().map(|pending| &pending.asked);
                        screen.prompt(asked.map(Asked::waits_for))?;
                    }
                    prompted = true;
                }
            }
        }
        let line = match chat.next_event(screen, turn.is_some())? {
            Event::Line(text) => Line { text, at: None },
            Event::Typed(text, at) => Line { text, at: Some(at) },
            Event::Answer(answer) => {
                if let Some(turn) = turn.as_mut().filter(|turn| !turn.cancelling) {
                    chat.answer_by_id(screen, turn, answer)?;
                }
                continue;
            }
            Event::Cut => {
                prompted = false;
                screen.aside(CUT)?;
                continue;
            }
            Event::Gone => return Ok(()),
            Event::InputClosed => {
                chat.input_closed = true;
                if let Some(turn) = turn.as_mut() {
                    chat.refuse_all(screen, turn)?;
                }
                continue;
            }
            Event::Interrupt => match turn.as_mut() {
                Some(turn) if !turn.interrupted => {
                    chat.stops(screen, turn)?;
                    continue;
                }
                // ⚠ It may be meant for a turn that ended as the key went down:
                // only one pressed after the person was told ends the chat.
                None if !screen.interrupt()? => {
                    if screen.live.is_none() {
                        prompted = false;
                    }
                    continue;
                }
                _ => return Ok(()),
            },
            Event::Agent(slot, sent) => {
                names_stand = chat.sent(screen, turn, slot, sent)?;
                continue;
            }
        };
        prompted = false;
        chat.typed(screen, turn, line)?;
    }
}

/// The parts of a chat that outlast a turn.
struct Chat<'a> {
    seats: Vec<Seat>,
    /// The slot of the agent working now.
    current: usize,
    next_slot: usize,
    revision: u64,
    /// What came while something else was waited for, in order.
    deferred: VecDeque<Event>,
    events: &'a Receiver<Event>,
    report: &'a mut dyn FnMut(&Source, &AgentEvent),
    /// Lines typed while an agent was busy, taken in order when none is.
    held: VecDeque<Line>,
    input_closed: bool,
    leaving: Option<Leaving>,
    /// Changes of model or mode whose answer was no longer waited for: the
    /// agent's slot, the request, and what was asked for.
    unheard: Vec<(usize, u64, Wanted)>,
    /// The person's other agents, as they last said what they can do.
    looked: Option<Vec<Other>>,
    /// The choices last listed with numbers to pick by, and the slot of the
    /// agent they are of: its models, and behind `true` its modes.
    listed: BTreeMap<bool, (usize, Vec<String>)>,
    /// Whether a wait can be cancelled and leave a working session.
    opened: bool,
    /// What each agent has said of its use, in the order they first did.
    used: Vec<Use>,
    record: Record,
    /// The snapshots of the files here, and what they say of the turns.
    files: Files,
    pending: Option<Pending>,
    /// Since when the last question was shown that went with no answer, until
    /// the first line typed under it or after.
    gone: Option<Instant>,
    /// Since when a line of those that ask for a yes has had nothing to ask,
    /// until the next line.
    unasked: Option<Instant>,
    /// Whether it was said of the message at hand that no snapshot watches the
    /// files during the review it asks for.
    unwatched: bool,
    /// The slot of the agent a message is about to go to, while what the
    /// agents have sent by then is taken.
    bound: Option<usize>,
    astray: Option<Astray>,
    /// The id of the agent that a message waits to go to, where the chat has not
    /// moved there yet.
    goes: Option<String>,
    /// The agent that worked before the chat moved, until the one it moved
    /// to has finished a turn: a first turn that fails goes back to it.
    before: Option<usize>,
    /// The folder its agents work in, held for the one that does.
    folder: Folder,
    place: Place<'a>,
}

impl Drop for Chat<'_> {
    /// Its agents end together, each given the same time.
    fn drop(&mut self) {
        Process::stop_all(self.seats.iter_mut().map(|seat| &mut seat.agent));
    }
}

impl Chat<'_> {
    /// Takes what the agent in `slot` sent. Whether it was only drawn.
    fn sent(
        &mut self,
        screen: &mut Output<'_, '_>,
        turn: &mut Option<Turn>,
        slot: usize,
        sent: Incoming,
    ) -> Result<bool> {
        match sent {
            Incoming::Notification { method, params } => match method.as_str() {
                UPDATE => return self.update(screen, turn.as_mut(), slot, &params),
                "$/cancel_request" => {
                    self.taken_back(screen, turn.as_mut(), slot, &params["requestId"])?;
                }
                _ => {}
            },
            Incoming::Request { id, method, params } => {
                self.asks(screen, turn.as_mut(), slot, id, &method, &params)?;
            }
            Incoming::Response { id, result } => {
                if let Some(active) = turn.take_if(|t| t.slot == slot && t.awaits(id)) {
                    *turn = self.prompt_answer(screen, active, result)?;
                } else if let Some(at) = self
                    .unheard
                    .iter()
                    .position(|(of, asked, _)| *of == slot && *asked == id)
                {
                    let (_, _, wanted) = self.unheard.remove(at);
                    self.answered(screen, slot, &wanted, &result)?;
                    self.check_review(screen, turn.as_mut().filter(|t| t.slot == slot))?;
                }
            }
            Incoming::Closed => self.closed(screen, turn, slot)?,
        }
        Ok(false)
    }

    /// Takes a `session/update` of the agent in `slot`, part of `turn` when
    /// that is its own. Whether it was only drawn.
    fn update(
        &mut self,
        screen: &mut Output<'_, '_>,
        turn: Option<&mut Turn>,
        slot: usize,
        params: &Value,
    ) -> Result<bool> {
        let mut turn = turn.filter(|turn| turn.slot == slot);
        let Ok(seat) = self.seat_mut(slot) else {
            return Ok(true);
        };
        let own = seat.session.is_its(params);
        let update = &params["update"];
        let kind = text(update, "sessionUpdate").filter(|_| own);
        let mut only_drawn = false;
        match kind.unwrap_or_default() {
            "config_option_update" => {
                self.options_said(screen, slot, update.get("configOptions"))?;
            }
            "current_mode_update" if seat.protocol.has_mode() => {
                self.mode_said(screen, slot, text(update, "currentModeId"))?;
            }
            "available_commands_update" => {
                seat.commands_by = None;
                seat.commands = Seat::commands_from(update);
            }
            "state_update" => match (seat.session.state(update), &mut turn) {
                (Some(begins), Some(turn)) => {
                    turn.state(begins, update);
                    // ⚠ Told to stop while it rested, an agent had nothing to
                    // stop, and need not say so: it is told again as it goes
                    // to work on what was stopped.
                    if begins && turn.cancelling {
                        seat.stop();
                    }
                }
                // The same where the turn is over by now: once.
                (Some(true), None) if std::mem::take(&mut seat.stop_owed) => {
                    seat.stop();
                    let title = seat.title.clone();
                    screen.beside_turn(&format!(
                        "({title} went to work on the message that was stopped: it is told to \
                         stop again)"
                    ))?;
                }
                _ => {}
            },
            _ => only_drawn = true,
        }
        if matches!(kind, Some("config_option_update" | "current_mode_update")) {
            self.check_review(screen, turn.as_deref_mut())?;
        }
        let happened = self.seat_mut(slot)?.session.heard(params);
        if only_drawn
            && own
            && let Some(turn) = &mut turn
        {
            turn.updated(update);
        }
        // ⚠ What comes to go on while its agent is in no turn has no end of a
        // turn to be said at. Anything it tells then can be word of that: it
        // can go to work by itself, and a command of its can end unsaid.
        let told =
            |one: &Happened| matches!(one.event, AgentEvent::Background(_) | AgentEvent::Agent(_));
        let (beside, told) = (turn.is_none(), happened.iter().any(told));
        for happened in happened {
            self.happened(screen, turn.as_deref_mut(), slot, happened)?;
        }
        if beside {
            self.comes_to_go_on(screen, slot, told)?;
        }
        Ok(only_drawn)
    }

    /// Takes what `happened` with the agent in `slot`: what is part of `turn`,
    /// its own, is kept of that; whoever is told of events is; and what a
    /// person is to see is drawn.
    fn happened(
        &mut self,
        screen: &mut Output<'_, '_>,
        turn: Option<&mut Turn>,
        slot: usize,
        happened: Happened,
    ) -> Result<()> {
        let Happened {
            session,
            turn: number,
            event,
        } = happened;
        let working = slot == self.current;
        let seat = self.seat(slot)?;
        // Another agent that its agent started talks to that one, not to the
        // person.
        let own = session == *seat.session.id();
        let title = seat.title.clone();
        let source = self.source(slot, session, number)?;
        // ⚠ What is left of an earlier turn, or of work beside this one, is no
        // part of the answer being recorded.
        let now = match &turn {
            Some(turn) => number == Some(turn.number),
            None => number.is_none(),
        };
        let draws = turn.as_ref().is_none_or(|turn| !turn.undrawn);
        // One begun between turns and told whole in this is part of its answer.
        let whole = matches!(&event, AgentEvent::Text(said)
            if number.is_none() && matches!(said.content, Content::Whole(_)));
        match (turn, &event) {
            // Whatever that is of, it is used as this goes on.
            (Some(turn), AgentEvent::Usage(Usage::Tokens(tokens))) => turn.uses(*tokens),
            (None, AgentEvent::Usage(Usage::Tokens(tokens))) => {
                if let Some(used) = self.used_by(slot) {
                    used.tokens.add(*tokens);
                }
            }
            (_, AgentEvent::Usage(Usage::Context(context))) if own => {
                if let Some(used) = self.used_by(slot) {
                    used.fills(context.clone());
                }
                if number.is_none() {
                    let id = self.seat(slot)?.id.clone();
                    self.keep_context(&id);
                }
            }
            (_, AgentEvent::Usage(Usage::Limit(limit))) => {
                if let Some(used) = self.used_by(slot) {
                    used.limit(limit.clone(), record::now());
                }
            }
            (turn, AgentEvent::PermissionRequest(request)) => {
                // ⚠ Told as the person is asked by now, with the answers that
                // has: nobody is told of one that nobody is asked.
                let asks = turn.map(|turn| turn.asks.iter_mut());
                let its = |ask: &&mut Ask| ask.is(&source, &request.id);
                let Some(ask) = asks.and_then(|mut asks| asks.find(its)) else {
                    return Ok(());
                };
                ask.hear(request, self.place.cwd);
                self.report_ask(ask);
                return Ok(());
            }
            (Some(turn), event) if now || whole => turn.heard(&source, event, own),
            // ⚠ What it says with no turn going on is drawn, and no answer
            // holds it: it is kept apart, as said after its turn. Not what
            // nobody was shown: one not working now has nobody to read it.
            (None, AgentEvent::Text(message)) if own && working && number.is_none() => {
                let seat = self.seat_mut(slot)?;
                if seat.had_turn {
                    seat.said_late.hear(message, false);
                }
            }
            _ => {}
        }
        if let AgentEvent::ToolCall(told) = &event
            && let Some(command) = told.call.line()
        {
            self.seat_mut(slot)?.beside.ran(command);
        }
        self.report(&source, &event);
        if !draws {
            return Ok(());
        }
        match &event {
            // What an agent not working now says has nobody to read it.
            AgentEvent::Text(message) if own && working => {
                screen.says(&source, message, &title, now)
            }
            AgentEvent::ToolCall(told) => screen.call(&source, told, &title, now && working),
            AgentEvent::Agent(started) => screen.started(&source, started, &title, now && working),
            _ => Ok(()),
        }
    }

    /// The agent in `slot` is gone, or nobody hears it any more: nothing of it
    /// goes on.
    fn gone(&mut self, slot: usize) -> Result<()> {
        self.keeps_late(slot)?;
        let given_up = self.seat_mut(slot)?.session.settle(Left::Gone);
        self.reports(slot, given_up)
    }

    /// Tells whoever is told of events of `event`.
    fn report(&mut self, source: &Source, event: &AgentEvent) {
        (self.report)(source, event);
    }

    /// Tells only that of what `happened` with the agent in `slot`: what no
    /// agent has said itself is not drawn.
    fn reports(&mut self, slot: usize, happened: Vec<Happened>) -> Result<()> {
        for Happened {
            session,
            turn,
            event,
        } in happened
        {
            let source = self.source(slot, session, turn)?;
            self.report(&source, &event);
        }
        Ok(())
    }

    /// Whose an event of the agent in `slot` is, in `session` and as part of
    /// `turn`.
    fn source(&self, slot: usize, session: Arc<str>, turn: Option<usize>) -> Result<Source> {
        Ok(Source {
            thread: Arc::from(self.place.thread),
            agent: Arc::from(self.seat(slot)?.id.as_str()),
            session,
            turn,
        })
    }

    /// Whose the events of `turn` itself are.
    fn source_of(&self, turn: &Turn) -> Result<Source> {
        let session = Arc::clone(self.seat(turn.slot)?.session.id());
        self.source(turn.slot, session, Some(turn.number))
    }

    /// The agent in `slot` has stopped. One that joined and has finished no
    /// turn leaves the chat with the agent before; any other that was
    /// working ends the chat, once nobody is asked for to go on in its place.
    fn closed(
        &mut self,
        screen: &mut Output<'_, '_>,
        turn: &mut Option<Turn>,
        slot: usize,
    ) -> Result<()> {
        let Ok(seat) = self.seat(slot) else {
            return Ok(());
        };
        let (id, title) = (seat.id.clone(), seat.title.clone());
        screen.end_line()?;
        self.gone(slot)?;
        screen.unwatches(&id);
        let working = slot == self.current;
        if working && self.before.is_none_or(|before| self.seat(before).is_err()) {
            // Whom these ask for is another, or is started anew.
            let asked = self.pending.as_ref().map(|pending| &pending.asked);
            if !matches!(asked, Some(Asked::Instead(..) | Asked::Review(..))) {
                return Err(Stopped { id }.into());
            }
            self.seat_mut(slot)?.stopped = true;
            return screen.aside(&format!(
                "({title} stopped: the chat goes on only with another agent)"
            ));
        }
        // One stopped in its turn has gone back, and said so, as that ended.
        let mut goes_back = working;
        if let Some(turn) = turn.take_if(|_| working) {
            self.over(screen, turn, Err(RpcError::unanswered(STOPPED)))?;
            goes_back = false;
        }
        let unsent = self.lost(screen, slot)?;
        if unsent || goes_back {
            self.back();
            self.stays(screen, if unsent { NOT_SENT } else { "" }, title)?;
        }
        Ok(())
    }

    /// Drops the agent in `slot`, which has stopped, and what waited on it:
    /// whether a message did, about to go to it or shown for a yes.
    fn lost(&mut self, screen: &mut Output<'_, '_>, slot: usize) -> Result<bool> {
        let Some(at) = self.seats.iter().position(|seat| seat.slot == slot) else {
            return Ok(false);
        };
        let gone = self.seats.remove(at);
        self.unheard.retain(|(of, _, _)| *of != slot);
        screen.note(&format!(
            "({} stopped; naming it again starts it anew)",
            gone.title
        ))?;
        // A first turn that fails has nothing here to go back to.
        self.before.take_if(|before| *before == slot);
        let awaited = self.pending.take_if(|pending| match &pending.asked {
            Asked::Send(Recipient::Open(to), _) => *to == slot,
            Asked::Send(Recipient::Retry(target), _) => target.id == gone.id,
            // ⚠ It was asked of that agent: a yes is none for the next one.
            Asked::Here(to, ..) | Asked::AsItIs(to, _, _) => *to == slot,
            Asked::Review(..) | Asked::Instead(..) | Asked::PutBack(_) => false,
        });
        if let Some(pending) = &awaited {
            self.gone = Some(pending.shown);
            if matches!(pending.asked, Asked::Send(..)) {
                screen.retire_proposal();
            }
            screen.settle()?;
        }
        Ok(self.bound == Some(slot) || awaited.is_some())
    }

    /// What to take next, waited for where nothing has come. ⚠ In a turn an
    /// interrupt is taken before all that came ahead of it: an agent can send
    /// more than is drawn in any time a person waits.
    fn next_event(&mut self, screen: &mut Output<'_, '_>, in_turn: bool) -> Result<Event> {
        self.shows(screen);
        // What an agent said after its turn can get a number between turns.
        self.replies(screen);
        while in_turn && let Ok(event) = self.receive(screen, Duration::ZERO) {
            if matches!(event, Event::Interrupt | Event::Gone) {
                return Ok(event);
            }
            self.deferred.push_back(event);
        }
        match self.deferred.pop_front() {
            Some(event) => Ok(event),
            None => loop {
                // ⚠ No agent says when a command of its is over that it no
                // longer watches, and no chat when it lets go of the folder
                // that work begun with no message is to have.
                // The idle screen also follows other chats taking or releasing the folder.
                let looks = !in_turn
                    && (self.folder.is_held()
                        || self.folder.is_wanted()
                        || screen.live.is_some() && self.place.folders.is_some());
                let timeout = if looks { folder::LOOK } else { Duration::MAX };
                match self.receive(screen, timeout) {
                    Ok(event) => return Ok(event),
                    Err(RecvTimeoutError::Timeout) => {
                        self.rests();
                        self.shows(screen);
                    }
                    Err(RecvTimeoutError::Disconnected) => bail!(INPUT_LOST),
                }
            },
        }
    }

    /// A wait can end on its own just as the terminal goes away. Check what
    /// came before starting more work, keeping ordinary input in order.
    fn shutting_down(&mut self, screen: &mut Output<'_, '_>) -> bool {
        if matches!(self.leaving, Some(Leaving::Now)) {
            return true;
        }
        while let Ok(event) = self.receive(screen, Duration::ZERO) {
            if matches!(event, Event::Gone) || matches!(event, Event::Interrupt) && screen.armed() {
                self.leaving = Some(Leaving::Now);
                return true;
            }
            if matches!(event, Event::Interrupt) {
                self.deferred.push_front(event);
            } else {
                self.deferred.push_back(event);
            }
        }
        false
    }

    /// An interrupt can already have arrived while the previous wait was
    /// unwinding. It must not wait behind a second folder lock or agent.
    fn wait_event(
        &mut self,
        screen: &mut Output<'_, '_>,
        left: Duration,
    ) -> Result<Event, RecvTimeoutError> {
        if matches!(self.leaving, Some(Leaving::Now)) {
            return Ok(Event::Gone);
        }
        if matches!(self.deferred.front(), Some(Event::Interrupt)) {
            self.deferred.pop_front();
            return Ok(Event::Interrupt);
        }
        self.receive(screen, left)
    }

    /// A line resets the warning when it arrives. Doing it again when a
    /// queued line is taken would forget a Ctrl-C pressed after that line.
    fn receive(
        &self,
        screen: &mut Output<'_, '_>,
        left: Duration,
    ) -> Result<Event, RecvTimeoutError> {
        let event = self.events.recv_timeout(left)?;
        if matches!(event, Event::Typed(..) | Event::Line(_) | Event::Cut) {
            screen.stays();
        }
        Ok(event)
    }

    /// The first session, or a replacement for the only working agent, is
    /// needed for the chat to stay open.
    fn stop_wait(&mut self, screen: &mut Output<'_, '_>) -> Result<bool> {
        if screen.interrupt()? {
            self.leaving = Some(Leaving::Now);
        }
        Ok(self.opened || self.leaving.is_some())
    }

    /// Takes what the agents have sent by now, before a message goes to the
    /// one in `slot`: that rests on it, and it is no part of the answer.
    /// What the person typed keeps its turn. Whether that agent is still
    /// there: if not, that nothing was sent has been said.
    fn hear_out(&mut self, screen: &mut Output<'_, '_>, slot: usize) -> Result<bool> {
        if self.shutting_down(screen) {
            return Ok(false);
        }
        // Left so where the chat ends over it: that message is not sent.
        self.bound = Some(slot);
        self.hear_deferred(screen, true)?;
        self.bound = None;
        screen.end_line()?;
        Ok(self.seat(slot).is_ok())
    }

    /// Takes what the agents sent while something else was waited for, and
    /// leaves what the person typed in its turn. With `all`, every message
    /// of theirs, where what comes next rests on them. Without, only what
    /// they said of their sessions, the rest left in its turn too: a line can
    /// name what they told of, and may move the chat away from one that has
    /// stopped since.
    fn hear_deferred(&mut self, screen: &mut Output<'_, '_>, all: bool) -> Result<()> {
        for event in std::mem::take(&mut self.deferred) {
            match event {
                Event::Agent(slot, sent)
                    if all || matches!(sent, Incoming::Notification { .. }) =>
                {
                    self.sent(screen, &mut None, slot, sent)?;
                }
                event => self.deferred.push_back(event),
            }
        }
        Ok(())
    }

    /// Does what a line asks between turns: an answer, a command, a move to
    /// what it names, or a message for the agent working now.
    fn take(&mut self, screen: &mut Output<'_, '_>, line: Line) -> Result<Option<Turn>> {
        if quits(&line.text) {
            self.quit(screen, false)?;
            return Ok(None);
        }
        if let Some(pending) = self.pending.take() {
            return self.decide(screen, pending, line);
        }
        if self.answers_gone(screen, &line)?
            || self.answers_nothing(screen, &line)?
            || self.strayed(screen, &line)?
        {
            return Ok(None);
        }
        let typed = line;
        let line = typed.text.as_str();
        if let Some((command, rest)) = command(line) {
            match (command, rest) {
                (Command::Model, "") => self.list_models(screen)?,
                (Command::Model, pick) => return self.pick_model(screen, pick),
                (Command::Mode, "") => self.list_modes(screen)?,
                (Command::Mode, pick) => {
                    let (mode, agent) = options::mode_pick(pick);
                    let picked = self.pick_mode(screen, mode, agent);
                    // The screen names the agent too, which a person need not.
                    if agent.is_some() {
                        screen.took_mode();
                    }
                    picked?;
                }
                (Command::Brief, name) => self.brief(screen, name)?,
                (Command::Changes, path) => self.changes(screen, path)?,
                (Command::Undo, "") => self.undo(screen, false)?,
                (Command::Undo, "all") => self.undo(screen, true)?,
                (Command::Undo, _) => {
                    screen.aside("(/undo takes no more than `all`: nothing was put back)")?
                }
                (Command::Handoff, "") => match self.record.change.clone() {
                    Some(change) => change.standing().show(screen)?,
                    None => screen.aside("(no handoff recorded in this chat)")?,
                },
                (Command::Retry, "") => self.retry(screen, false)?,
                (Command::Thread, rest) => self.thread(screen, rest)?,
                (Command::Note, rest) => self.note(screen, rest)?,
                (Command::Pin, rest) => self.pin(screen, rest)?,
                (Command::Unpin, rest) => self.unpin(screen, rest)?,
                (Command::Exclude, rest) => self.exclude(screen, rest, true)?,
                (Command::Include, rest) => self.exclude(screen, rest, false)?,
                (Command::Help, "") => {
                    screen.listed(&HELP.lines().map(plain).collect::<Vec<_>>())?
                }
                (Command::Usage, "") => self.usage(screen, now())?,
                (Command::Stop, "") => self.stop_beside(screen, None)?,
                (Command::Keep, "") => self.keep_beside(screen, None, false)?,
                (Command::Reviewer, rest) => return self.review(screen, rest),
                (Command::Redo, "") => self.redo(screen)?,
                // A bare /quit or /exit was taken before any pending question.
                (
                    Command::Handoff
                    | Command::Retry
                    | Command::Help
                    | Command::Usage
                    | Command::Stop
                    | Command::Keep
                    | Command::Redo
                    | Command::Quit
                    | Command::Exit,
                    _,
                ) => {
                    let name = line.split_whitespace().next().unwrap_or_default();
                    screen.aside(&format!("(use {name} on its own)"))?;
                }
            }
            if matches!(command, Command::Undo | Command::Redo | Command::Retry) {
                self.may_have_asked();
            }
            return Ok(None);
        }
        if let Some((name, _)) = addressed(line)
            && !self.is_theirs(name)
            && self.matching(name).is_empty()
            && !self.hear_commands(screen, self.current)?
        {
            return Ok(None);
        }
        if let Some((name, message)) = addressed(line)
            && !self.is_theirs(name)
        {
            let Some(target) = self.resolve(screen, name)? else {
                self.strays(format!("`{}`", printable(name)), false);
                return Ok(None);
            };
            let said = format!("/{name}");
            let Some((target, message)) = self.one_alone(screen, target, &said, message)? else {
                return Ok(None);
            };
            return self.go_to(screen, target, message, typed.at.is_some(), None);
        }
        match self.led(screen, &typed)? {
            Led::To(target, message) => {
                return self.go_to(screen, target, message, typed.at.is_some(), None);
            }
            Led::Nowhere => return Ok(None),
            Led::Here => {}
        }
        self.says(screen, line)
    }

    /// Sends `text`, as it is, to the agent working now.
    fn says(&mut self, screen: &mut Output<'_, '_>, text: &str) -> Result<Option<Turn>> {
        self.tell_mentions(screen, text, None)?;
        // The first message since the chat moved hands work over too.
        let hands_over = self.before.is_some();
        let turn = self.send(screen, text, None, false, None, None)?;
        if hands_over && turn.is_some() {
            self.may_have_asked();
        }
        Ok(turn)
    }
}
