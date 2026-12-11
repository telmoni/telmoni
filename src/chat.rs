//! A conversation shared by coding agents in the terminal or an editor. Each agent keeps its
//! own session. When the working agent changes, the chat record supplies what it missed.

pub mod board;
mod changes;
pub(crate) use changes::some;
pub mod check;
pub mod evals;
mod handoff;
use handoff::{Change, Stage};

mod ledger;
pub mod memories;
pub mod reviews;
pub mod runs;
mod settings;
pub(crate) mod snapshots;
pub mod testing;
pub mod zed;

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tracing::debug;

use crate::acp::{
    self, Agent, Answer, Choice, Incoming, Offer, RpcError, Said, SignIn, called, mode_option,
    models, modes, protocol, text, unanswered,
};
use crate::auth::storage::{private_dir, private_file};
use crate::transport::{one_line, printable, printable_error};

/// What a chat waits on: its agents, each by the slot it was started in,
/// and the person.
#[derive(Debug)]
pub enum Event {
    Agent(usize, Incoming),
    Editor(crate::zed::Command),
    EditorPermission(u64, protocol::RequestPermissionResponse),
    EditorClosed,
    Review(usize, reviews::Update),
    /// What the run of that number says of itself.
    Run(usize, runs::Update),
    /// How the tests of that number ended, or why they did not.
    Tested(usize, Result<testing::Tests, String>),
    /// A key pressed on the board, or none when it is to be drawn again; and
    /// the terminal's columns and lines then.
    Board(Option<board::Key>, (usize, usize)),
    /// A line the person typed, without its newline.
    Line(String),
    /// An edited line belongs only to the prompt that collected it.
    Edited(String, Option<Instant>),
    InputError(String),
    /// The person's input ended.
    InputClosed,
    /// The person asked to stop: the turn first, then the chat.
    Interrupt,
}

/// A fresh approval and its prompt.
pub type Question = (Instant, &'static str);

/// A person at a terminal: where they are told what to type, and how long a
/// permission request must have been shown before a line can answer it. A
/// line typed sooner was typed before the request could be read.
pub struct Terminal<'a> {
    pub hint: &'a mut dyn Write,
    pub prompt: Option<&'a mut dyn FnMut(Option<Question>)>,
    /// Told the names a line can start with, to list them as one is typed.
    pub names: Option<&'a mut dyn FnMut(Vec<Name>)>,
    /// Shows the board on the whole screen, its lines in order, or with
    /// none gives the screen back to the chat.
    pub board: Option<&'a mut dyn FnMut(Option<Vec<String>>)>,
    pub settle: Duration,
    /// Whether it takes colour: what cannot be picked from a list is dimmed.
    pub colour: bool,
}

/// A name a line can start with, after its `/`, as a terminal lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub name: String,
    /// What it is and how it stands, in a few words.
    pub about: String,
    /// Whether it is not ready to be sent to.
    pub dim: bool,
}

/// The chat's own commands, each with what a list says of it.
const COMMANDS: [(&str, &str); 24] = [
    ("model", "List agents and models; /model <number> picks one"),
    (
        "mode",
        "List the working agent's modes; /mode <number> picks one",
    ),
    (
        "ask",
        "<agent> <question>: start an independent review in a copy of the files",
    ),
    (
        "check",
        "<agent>: have that agent check what the turns changed",
    ),
    (
        "run",
        "<agent or model> = <task>: start it on the task in a copy of its own; asks first",
    ),
    (
        "eval",
        "<agents or models> = <task>: give it to each in a run of its own, then compare; \
         asks first",
    ),
    ("runs", "Show the writer, and each review and run"),
    (
        "board",
        "Show every agent, review and run on the whole screen; q goes back",
    ),
    ("stop", "<number>: stop that review or run"),
    (
        "diff",
        "<number>: list what that run changed in its copy; /diff <number> <file> shows one",
    ),
    (
        "keep",
        "<number>: put that run's changes in the files here; asks first",
    ),
    ("discard", "<number>: delete that run's copy; asks first"),
    (
        "brief",
        "<name>: preview what that agent would receive to catch up",
    ),
    (
        "handoff",
        "Inspect the last handoff and its delivery status",
    ),
    (
        "retry",
        "Preview an interrupted handoff and choose whether to send it",
    ),
    (
        "remember",
        "<fact>: save it for this folder; every agent that works here is given it",
    ),
    (
        "memory",
        "Show this folder's memories; /memory retire <number> stops one being given",
    ),
    (
        "changes",
        "List the files the last turn changed; /changes <file> shows one",
    ),
    (
        "undo",
        "Put a turn's files back as they were before it; asks first",
    ),
    ("redo", "Take the last /undo back; asks first"),
    (
        "usage",
        "Show what each agent said it used since the chat was opened",
    ),
    ("help", "Show the chat's commands and the terminal's keys"),
    (
        "quit",
        "End the chat; asks first while a turn, a check, a review, a run or tests are going",
    ),
    ("exit", "End the chat, as /quit does"),
];

/// Another of the person's agents, as the model list shows it.
#[derive(Debug)]
pub struct Other {
    pub id: String,
    pub name: String,
    /// What it said when asked, or why it could not be asked.
    pub said: Result<Said, String>,
    /// Its own command to sign in with, where this CLI knows it.
    pub sign_in_with: Option<&'static str>,
}

/// Where a chat is held and what it can reach beyond its first agent.
pub struct Place<'a> {
    /// The folder every agent works in.
    pub cwd: &'a Path,
    /// The first agent's id.
    pub first: &'a str,
    /// The person's other agents found on this machine, by id and name: the
    /// ones a line can name.
    pub agents: Vec<(String, String)>,
    /// Asks the other agents what they can do, when their models are needed.
    pub others: &'a dyn Fn() -> Vec<Other>,
    /// Starts one of them by id, its messages sent as from the given slot.
    pub start: &'a dyn Fn(&str, usize) -> Result<Agent>,
    pub review: &'a dyn Fn(&str, usize, String) -> Result<reviews::Worker>,
    /// Starts a run: its agent at work on its task in a checkout made for
    /// it, beside the chat.
    pub run: &'a dyn Fn(runs::Start) -> Result<runs::Worker>,
    /// How Git is started to read a run's checkout once its agent has
    /// gone: given the checkout, the chat's store of snapshots and the
    /// run's own folder.
    pub view: &'a dyn Fn(&Path, &Path, &Path) -> Result<runs::View>,
    /// Starts a project's tests in a checkout made for them, beside the
    /// chat.
    pub test: &'a dyn Fn(testing::Start) -> Result<testing::Worker>,
    /// The folder each run's checkout is made in, under its number; none
    /// starts no run.
    pub runs: Option<PathBuf>,
    /// The file this machine's evaluations are recorded in; none starts no
    /// evaluation.
    pub evaluations: Option<PathBuf>,
    /// The file this machine's memories are recorded in; none saves none,
    /// and gives none.
    pub memories: Option<PathBuf>,
    /// The file the chat's record is written to; none keeps it in memory.
    pub record: Option<PathBuf>,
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

/// How a turn ended: its agent's answer to the prompt, or its refusal.
pub(crate) type Ended = Result<protocol::PromptResponse, RpcError>;

/// The agent a request waited on stopped before answering it.
#[derive(Debug)]
pub(crate) struct Gone;

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the agent stopped before it began")
    }
}

impl std::error::Error for Gone {}

/// What a line typed before a question could be read is told.
pub(crate) const TOO_SOON: &str = "(typed before the question could be read: answer it again)";

/// What is said to an answer to a yes-or-no question that is neither.
pub(crate) const YES_OR_NO: &str = "(answer yes or no)";

/// `line` as an answer to a yes-or-no question, where it is one.
pub(crate) fn yes_or_no(line: &str) -> Option<bool> {
    match line.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Some(true),
        "n" | "no" => Some(false),
        _ => None,
    }
}

/// Why a chat ends when nothing can send it events any more.
const INPUT_LOST: &str = "the chat's input was lost";

/// What a line typed while a check is going is told.
const HELD_BY_CHECK: &str = "(held until this check ends)\n";

/// The most turns of a reopened chat drawn again.
const REDRAWN: usize = 6;

/// How long an agent has to answer `initialize` and open a session.
const START_LIMIT: Duration = Duration::from_secs(120);

/// Holds a chat, `first` working in it, until the input ends. A question
/// goes to the terminal's `hint`, since `out` may be a file.
pub fn run(
    first: Agent,
    events: &Receiver<Event>,
    out: &mut dyn Write,
    terminal: Option<Terminal<'_>>,
    place: Place<'_>,
) -> Result<()> {
    let (mut chat, unrecorded) = Chat::new(place, events);
    let mut terminal = terminal;
    // A line can be typed, and so name something, while the first agent starts.
    if let Some(names) = terminal.as_mut().and_then(|at| at.names.as_mut()) {
        names(chat.names());
    }
    let seat = chat.open(first, 0, chat.place.first.to_owned())?;
    let heading = format!("{} {}", seat.title, seat.version);
    chat.seats.push(seat);
    writeln!(out, "{}", heading.trim_end())?;

    let mut screen = Screen::new(out, terminal);
    if let Some(why) = unrecorded {
        screen.note(&format!("(this chat is not recorded: {why})"))?;
    }
    chat.redraw(&mut screen)?;
    // A reopened chat says what changed in the files while it was closed.
    if chat.files.seen() {
        chat.look(&mut screen)?;
    }
    if let Some(change) = &chat.record.change {
        screen.aside(&change.summary())?;
    }
    let mut turn: Option<Turn> = None;
    // The prompt is shown once for each line it asks for.
    let mut prompted = false;
    // What is only drawn leaves the names a line can start with as told.
    let mut names_stand = false;
    loop {
        if let Some(why) = chat.record.unwritten.take() {
            screen.note(&format!("(this chat is no longer recorded: {why})"))?;
        }
        // What a check found is sent, or is not, once the person has answered for it.
        chat.check_sent(&mut screen, turn.is_some())?;
        // A chat told to end does so once nothing is going: a check that
        // waits on an answer still is.
        if chat.leaving.is_some() && turn.is_none() && chat.check.is_none() && !chat.beside_busy() {
            screen.end_line()?;
            return Ok(());
        }
        // One permission request is shown at a time, the oldest first: those
        // made while the board shows wait in its list until the person goes
        // back to the chat.
        if chat.board.is_none() {
            chat.show_ask(&mut screen, turn.as_mut())?;
        }
        let question = chat
            .leaving
            .and_then(|leaving| match leaving {
                Leaving::Asked(shown) => Some((shown, "wait or stop? ")),
                Leaving::Soon => None,
            })
            .or_else(|| chat.pending.as_ref().map(|p| (p.shown, "yes or no? ")))
            .or_else(|| {
                chat.ask_shown(turn.as_ref())
                    .map(|shown| (shown, "choice? "))
            })
            .or_else(|| {
                chat.review_approval
                    .as_ref()
                    .map(|a| (a.shown, "yes or no? "))
            });
        // Any other question takes the screen back from the board.
        if question.is_some() {
            chat.close_board(&mut screen);
        }
        if chat.board.is_some() {
            chat.draw_board(&mut screen, turn.as_ref());
        } else if let Some(prompt) = screen.prompt.as_mut() {
            prompt(question);
        }
        if !std::mem::take(&mut names_stand)
            && let Some(names) = screen.names.as_mut()
        {
            names(chat.names());
        }
        // A change of model or agent is settled before anything else is sent,
        // and what was typed before a run asked permission waits behind the
        // answer.
        if turn.is_none()
            && chat.changing.is_none()
            && chat.review_approval.is_none()
            && chat.deferred_updates.is_empty()
            && !chat.run_asks()
        {
            // A typed message never answers a question: it waits for the answer.
            let waits = chat.pending.is_some()
                && !chat.input_closed
                && chat.held.front().is_some_and(|(_, typed)| *typed);
            // ⚠ A check holds what is typed, as a turn does, so that nothing
            // else sends its agents anything: only an answer it asks for is
            // taken.
            let checking = chat.check.is_some() && chat.pending.is_none();
            let next = if waits || checking {
                None
            } else {
                chat.held.pop_front()
            };
            match next {
                Some((line, typed)) => {
                    // Nobody is left to answer the question it waited behind.
                    if typed && chat.pending.is_some() {
                        continue;
                    }
                    // What an idle agent sent late may have left a line open.
                    screen.end_line()?;
                    if chat.pending.is_none() && chat.run_command(&mut screen, None, &line)? {
                        continue;
                    }
                    turn = chat.take(&mut screen, &line)?;
                    continue;
                }
                None if chat.input_closed && !chat.beside_busy() => {
                    screen.end_line()?;
                    return Ok(());
                }
                None => {
                    if !prompted && screen.prompt.is_none() {
                        screen.hint(if chat.pending.is_some() {
                            "yes or no? "
                        } else {
                            "> "
                        })?;
                    }
                    prompted = true;
                }
            }
        }
        let Some(event) = chat
            .deferred_updates
            .pop_front()
            .or_else(|| events.recv().ok())
        else {
            bail!(INPUT_LOST);
        };
        if matches!(event, Event::Line(_) | Event::Edited(..)) {
            prompted = false;
        }
        let typed = matches!(event, Event::Edited(..));
        match event {
            Event::Editor(_) | Event::EditorPermission(..) | Event::EditorClosed => {}
            Event::Review(id, update) => {
                // A check's first look can end in a turn, on what it found.
                if let Some(begun) = chat.review_event(&mut screen, id, update, turn.is_some())? {
                    turn = Some(begun);
                }
                names_stand = true;
            }
            Event::Run(id, update) => {
                chat.run_event(&mut screen, id, update, turn.is_some())?;
                // A run's turn that ends untested can be the last an evaluation waits on.
                chat.compare_evals(&mut screen)?;
                names_stand = true;
            }
            Event::Tested(job, ended) => {
                chat.tested(&mut screen, job, ended)?;
                names_stand = true;
            }
            Event::Board(key, size) => {
                chat.board_key(&mut screen, turn.as_ref(), key, size);
                names_stand = true;
            }
            Event::InputError(why) => bail!("terminal input: {why}"),
            Event::Edited(_, source) if source != question.map(|(shown, _)| shown) => {}
            Event::Line(line) | Event::Edited(line, _)
                if (line.trim() == "/runs" || chat_command(&line, "stop").is_some())
                    && chat.run_command(&mut screen, turn.as_ref(), &line)? => {}
            Event::Line(line) | Event::Edited(line, _)
                if matches!(chat.leaving, Some(Leaving::Asked(_))) =>
            {
                chat.leave(&mut screen, turn.as_mut(), &line)?;
            }
            // A person is not kept waiting behind a turn to leave.
            Event::Line(line) | Event::Edited(line, _)
                if chat.leaving.is_none() && screen.hint.is_some() && quits(&line) =>
            {
                chat.quit(&mut screen, turn.is_some())?;
            }
            Event::Edited(line, Some(_)) if chat.pending.is_some() => {
                turn = chat.take(&mut screen, &line)?;
            }
            Event::Edited(line, Some(shown))
                if chat
                    .review_approval
                    .as_ref()
                    .is_some_and(|a| a.shown == shown) =>
            {
                chat.approve_review(&mut screen, &line, turn.is_some())?;
            }
            Event::Line(line) | Event::Edited(line, _)
                if chat.leaving.is_none()
                    && chat.pending.is_none()
                    && chat.review_approval.is_none()
                    && !chat.asking(turn.as_ref())
                    && chat.run_command(&mut screen, turn.as_ref(), &line)? => {}
            Event::Line(_) if chat.review_approval.is_some() && !chat.asking(turn.as_ref()) => {}
            // ⚠ A line answers the one request that is shown, a run's as a
            // turn's: never one still waiting behind it.
            Event::Line(line) | Event::Edited(line, _)
                if chat.pending.is_none() && chat.run_asks() =>
            {
                chat.answer_run(&mut screen, &line)?;
            }
            Event::Line(line) | Event::Edited(line, _) => match turn.as_mut() {
                Some(turn) if !turn.asks.is_empty() => {
                    let agent = chat.agent(turn.slot)?;
                    turn.answer(agent, &mut screen, &line)?;
                }
                _ if chat.leaving.is_some() => {
                    if !line.trim().is_empty() {
                        screen.aside("(the chat is ending: nothing was sent)")?;
                    }
                }
                Some(_) => {
                    if !line.trim().is_empty() {
                        screen.hint(if chat.check.is_some() {
                            HELD_BY_CHECK
                        } else {
                            "(held until this turn ends)\n"
                        })?;
                        chat.held.push_back((line, typed));
                    }
                }
                None if line.trim().is_empty() => {}
                None => {
                    if chat.check.is_some() && chat.pending.is_none() {
                        screen.hint(HELD_BY_CHECK)?;
                    }
                    chat.held.push_back((line, typed));
                }
            },
            Event::InputClosed => {
                chat.input_closed = true;
                // A terminal whose input has ended shows no board.
                chat.board = None;
                chat.review_approval.take();
                if let Some(turn) = turn.as_mut() {
                    turn.refuse_all(chat.agent(turn.slot)?)?;
                }
                chat.refuse_runs();
            }
            Event::Interrupt => match turn.as_mut() {
                Some(turn) if !turn.cancelling => {
                    chat.cancel(turn)?;
                    screen.note("(stopping this turn; interrupt again to end the chat)")?;
                }
                None if chat.stop_look() => {
                    screen.note("(stopping this check; interrupt again to end the chat)")?;
                }
                _ => {
                    screen.end_line()?;
                    return Ok(());
                }
            },
            Event::Agent(slot, Incoming::Update(update)) => {
                match &*update {
                    protocol::SessionUpdate::ConfigOptionUpdate(said) => {
                        chat.options_said(&mut screen, slot, &said.config_options)?;
                    }
                    protocol::SessionUpdate::CurrentModeUpdate(said) => {
                        let mode = said.current_mode_id.to_string();
                        chat.mode_said(&mut screen, slot, Some(&mode))?;
                    }
                    protocol::SessionUpdate::AvailableCommandsUpdate(said) => {
                        if let Ok(seat) = chat.seat_mut(slot) {
                            seat.commands = said
                                .available_commands
                                .iter()
                                .map(|command| (command.name.clone(), command.description.clone()))
                                .collect();
                        }
                    }
                    protocol::SessionUpdate::UsageUpdate(usage) => {
                        if let Some(used) = chat.used_by(slot) {
                            used.heard(usage, now());
                        }
                    }
                    protocol::SessionUpdate::Plan(plan) => {
                        if let Ok(seat) = chat.seat_mut(slot) {
                            seat.plan = board::steps(plan);
                        }
                    }
                    // What an agent not working now says has nobody to read it.
                    _ if slot != chat.current => {
                        debug!(slot, "an update from an agent not working now");
                    }
                    update => {
                        if let Some(turn) = turn.as_mut().filter(|turn| turn.slot == slot) {
                            turn.heard(update);
                        }
                        screen.update(update)?;
                        names_stand = true;
                    }
                }
            }
            // An agent's word on its sign-in is asked for, never drawn.
            Event::Agent(_, Incoming::SignIn(_)) => {}
            Event::Agent(slot, Incoming::Permission { id, request }) => {
                match turn.as_mut() {
                    Some(turn) if turn.slot == slot && !turn.cancelling && !chat.input_closed => {
                        let mut ask = Ask::new(id, &request, screen.drawing.tool_called(&request));
                        if ask.options.is_empty() {
                            // Nothing the person could pick.
                            chat.agent(slot)?.respond(&ask.id, acp::cancelled())?;
                            screen.note(
                                "(the agent asked permission and offered no answer: refused)",
                            )?;
                        } else {
                            if let Some(waiting) = chat.review_approval.take() {
                                screen.aside(&waiting.cancelled_for("the writer's"))?;
                            }
                            chat.asked += 1;
                            ask.order = chat.asked;
                            turn.asks.push_back(ask);
                        }
                    }
                    // Nobody to ask: outside its turn, or one being stopped.
                    _ => chat.agent(slot)?.respond(&id, acp::cancelled())?,
                }
            }
            Event::Agent(slot, Incoming::Response { id, result }) => {
                if let Some(mut ended) =
                    turn.take_if(|turn| turn.slot == slot && turn.request == id)
                {
                    let result = acp::turn(result);
                    // The agent ended the turn over what it had asked.
                    if ended.handoff {
                        let stage = if result.is_ok() {
                            Stage::Received
                        } else {
                            Stage::Rejected
                        };
                        if chat.record.mark(stage).is_err() {
                            screen.aside("(the agent answered, but its response could not be saved for recovery)")?;
                        }
                    }
                    ended.refuse_all(chat.agent(slot)?)?;
                    screen.end_turn(&result)?;
                    let after = chat.snapshot(&mut screen)?;
                    chat.missed(&mut screen)?;
                    let changed = chat.ended(&ended, &result, after.as_deref());
                    if let Some(line) = chat.back_after(&result) {
                        screen.note(&line)?;
                    }
                    if let Some(line) = changed {
                        screen.hint(&format!("{line}\n"))?;
                    }
                    if let Some(line) = chat.turn_used(slot, &result, now()) {
                        screen.hint(&format!("{line}\n"))?;
                    }
                    chat.check_answered(&mut screen, &ended, &result, after.as_deref())?;
                } else if let Some((_, _, wanted)) = chat
                    .changing
                    .take_if(|(asked_of, asked, _)| *asked_of == slot && *asked == id)
                {
                    match wanted {
                        Wanted::Model(picked) => {
                            chat.model_answered(&mut screen, slot, &picked, &result)?;
                            if let Some(message) = chat.after_change.take() {
                                turn = chat.send_on(&mut screen, slot, &picked, &message)?;
                            }
                        }
                        Wanted::Mode(picked) => {
                            chat.mode_answered(&mut screen, slot, &picked, &result)?;
                        }
                    }
                }
            }
            Event::Agent(slot, Incoming::Closed) => {
                screen.end_line()?;
                if slot == chat.current {
                    let id = chat.seat(slot)?.id.clone();
                    return Err(Stopped { id }.into());
                }
                chat.lost(&mut screen, slot)?;
            }
        }
    }
}

/// An agent the chat has started, and its session.
struct Seat {
    slot: usize,
    id: String,
    /// Its name as it gives it, printable.
    title: String,
    version: String,
    agent: Agent,
    stopped: bool,
    session: String,
    /// Its models, when it offers a choice, and the id of the session option
    /// that holds them.
    models: Option<(String, Offer)>,
    modes: Option<Modes>,
    /// The commands of its own it says a line may start with, each with
    /// what it says of it.
    commands: Vec<(String, String)>,
    /// How much of the record it has been told of, or wrote.
    seen: Seen,
    /// Whether the person has seen and passed what it is sent to catch up.
    trusted: bool,
    /// Whether its session has had its first message, which this folder's
    /// memories open.
    opened: bool,
    /// Its plan, as it last reported it.
    plan: Vec<board::Step>,
}

/// An agent's modes, and how a change of mode is asked for.
struct Modes {
    /// The id of the session option that holds them; none when they are the
    /// session's own, changed as its mode.
    option: Option<String>,
    offer: Offer,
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

/// A change asked of an agent, by the id of what was asked for.
enum Wanted {
    Model(String),
    Mode(String),
}

/// A chat told to end.
#[derive(Clone, Copy)]
enum Leaving {
    /// The person is asked whether to wait for what is going or stop it,
    /// since when.
    Asked(Instant),
    /// It ends once nothing is going.
    Soon,
}

#[derive(Default)]
struct Seen {
    through: usize,
    own: Vec<usize>,
}

impl Seen {
    fn caught_up(&mut self, through: usize) {
        self.through = self.through.max(through);
        self.own.retain(|&entry| entry >= self.through);
    }

    fn spoke(&mut self, index: usize) {
        if index == self.through {
            self.through += 1;
        } else {
            // A review can finish between this session's prompt and its reply.
            self.own.push(index);
        }
    }

    /// Takes back that `index` was seen, what was to carry it not sent.
    fn missed(&mut self, index: usize) {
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
    fn on(&self, model: &str) -> bool {
        self.models
            .as_ref()
            .is_some_and(|(_, offer)| offer.current == model)
    }

    /// Its name, and its model's when it says.
    fn signed(&self) -> String {
        match &self.models {
            Some((_, offer)) => {
                format!("{} · {}", self.title, printable(offer.current_name()))
            }
            None => self.title.clone(),
        }
    }
}

/// What a line that names an agent or a model asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    /// The agent's id.
    id: String,
    /// Its name, printable.
    name: String,
    /// The model, by its id, when one was named.
    model: Option<String>,
}

enum Recipient {
    Open(usize),
    Retry(Target),
}

/// What the person is asked a yes or no to.
enum Asked {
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

/// What works beside the chat's own turns, each under a number: a review,
/// which reads, or a run, which changes a copy of its own.
enum Beside {
    Review(Box<reviews::Run>),
    Run(Box<runs::Run>),
}

impl Beside {
    /// Whether it is at work: a chat does not end under it unasked.
    fn busy(&self) -> bool {
        match self {
            Self::Review(review) => review.active(),
            Self::Run(run) => run.busy(),
        }
    }

    /// What it is, in a word.
    fn kind(&self) -> &'static str {
        match self {
            Self::Review(_) => "review",
            Self::Run(_) => "run",
        }
    }

    /// Tells it to stop, when it has an agent: whether it had.
    fn stop(&mut self) -> bool {
        match self {
            Self::Review(review) => review.stop(),
            Self::Run(run) => run.stop(),
        }
    }
}

/// What worked beside a reopened chat, as its record's lines say: each
/// review and run under its number, none started again. Its evaluations
/// are kept apart.
fn restore(rows: &[Value]) -> Vec<Beside> {
    let mut all = Vec::new();
    for row in rows {
        reviews::Run::heed(&mut all, row);
        runs::Run::heed(&mut all, row);
    }
    all
}

/// A question shown to the person, waiting for their yes.
struct Pending {
    asked: Asked,
    shown: Instant,
}

impl Pending {
    /// `asked`, shown from now.
    fn now(asked: Asked) -> Self {
        Self {
            asked,
            shown: Instant::now(),
        }
    }
}

/// The parts of a chat that outlast a turn.
struct Chat<'a> {
    seats: Vec<Seat>,
    /// The slot of the agent working now.
    current: usize,
    next_slot: usize,
    /// Each review and run, under its number less one.
    runs: Vec<Beside>,
    /// Each evaluation of runs, in the order they began.
    evals: Vec<evals::Eval>,
    /// What each session of the chat was given of this folder's memories.
    given: Vec<memories::Given>,
    /// How many tests have been started, each numbered so.
    jobs: usize,
    /// The permission requests of runs that wait for the person, each with
    /// its run's number: the first is the one shown, when one of them is.
    asks: VecDeque<(usize, Ask)>,
    /// How many permission requests have been taken in, a turn's and a
    /// run's alike: each is numbered so, to be shown in the order they came.
    asked: usize,
    review_approval: Option<reviews::Approval>,
    /// The check going on, when one is.
    check: Option<check::Check>,
    /// The board, while it shows.
    board: Option<board::Board>,
    deferred_updates: VecDeque<Event>,
    events: &'a Receiver<Event>,
    /// Lines typed while an agent was busy, sent in order when none is.
    held: VecDeque<(String, bool)>,
    input_closed: bool,
    leaving: Option<Leaving>,
    /// A change of model or mode an agent has not answered: its slot, the
    /// request, and what was asked for.
    changing: Option<(usize, u64, Wanted)>,
    /// The person's other agents, as they last said what they can do.
    looked: Option<Vec<Other>>,
    /// What each agent has said of its use, in the order they first did.
    used: Vec<Use>,
    record: Record,
    /// The snapshots of the files here, and what they say of the turns.
    files: changes::Files,
    pending: Option<Pending>,
    /// A message to send once the change of model asked for is answered.
    after_change: Option<String>,
    /// The agent that worked before the chat moved, until the one it moved
    /// to has finished a turn: a first turn that fails goes back to it.
    before: Option<usize>,
    place: Place<'a>,
    mcp_servers: Vec<protocol::McpServer>,
}

impl<'a> Chat<'a> {
    fn new(place: Place<'a>, events: &'a Receiver<Event>) -> (Self, Option<String>) {
        let (mut record, unrecorded) = Record::open(place.record.as_deref(), place.cwd);
        let files = std::mem::take(&mut record.files).kept_in(place.files.clone(), place.cwd);
        let chat = Self {
            seats: Vec::new(),
            current: 0,
            next_slot: 1,
            review_approval: None,
            check: None,
            board: None,
            runs: std::mem::take(&mut record.beside),
            evals: std::mem::take(&mut record.evals),
            given: std::mem::take(&mut record.given),
            jobs: 0,
            asks: VecDeque::new(),
            asked: 0,
            deferred_updates: VecDeque::new(),
            events,
            held: VecDeque::new(),
            input_closed: false,
            leaving: None,
            changing: None,
            looked: None,
            used: Vec::new(),
            record,
            files,
            pending: None,
            after_change: None,
            before: None,
            mcp_servers: Vec::new(),
            place,
        };
        (chat, unrecorded)
    }
}

impl Chat<'_> {
    fn seat(&self, slot: usize) -> Result<&Seat> {
        self.seats
            .iter()
            .find(|seat| seat.slot == slot)
            .with_context(|| format!("no agent in slot {slot}"))
    }

    fn seat_mut(&mut self, slot: usize) -> Result<&mut Seat> {
        self.seats
            .iter_mut()
            .find(|seat| seat.slot == slot)
            .with_context(|| format!("no agent in slot {slot}"))
    }

    /// The slot of the agent `id`, when the chat has started it.
    fn slot_of(&self, id: &str) -> Option<usize> {
        self.seats
            .iter()
            .find(|seat| seat.id == id && !seat.stopped)
            .map(|seat| seat.slot)
    }

    /// The agent working now, signed with its model.
    fn working(&self) -> String {
        self.seat(self.current).map_or_default(Seat::signed)
    }

    /// `what` happened, the agent working now staying.
    fn still(&self, what: &str) -> String {
        format!("({what}; still {})", self.working())
    }

    fn agent(&mut self, slot: usize) -> Result<&mut Agent> {
        Ok(&mut self.seat_mut(slot)?.agent)
    }

    /// Drops the idle agent in `slot`, which has stopped, and what waited on it.
    fn lost(&mut self, screen: &mut Screen<'_, '_>, slot: usize) -> Result<()> {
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
    fn open(&mut self, mut agent: Agent, slot: usize, id: String) -> Result<Seat> {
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

    /// Sends a request to `agent`, in `slot`, and waits for its answer. What
    /// the person types meanwhile is held, and what other agents ask refused.
    fn answer(
        &mut self,
        agent: &mut Agent,
        slot: usize,
        asked: protocol::ClientRequest,
    ) -> Result<Answer> {
        let method = &asked.method().to_owned();
        // One that takes no request has stopped, as one that closes before it answers.
        let Ok(request) = agent.request(asked) else {
            return Err(Gone.into());
        };
        let deadline = Instant::now() + START_LIMIT;
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(unanswered(method, START_LIMIT));
            };
            match self.events.recv_timeout(remaining) {
                Ok(Event::Agent(from, Incoming::Response { id, result }))
                    if from == slot && id == request =>
                {
                    return result.map_err(|refusal| refused(method, &refusal));
                }
                Ok(Event::Agent(from, Incoming::Permission { id, .. })) => {
                    if from == slot {
                        agent.respond(&id, acp::cancelled())?;
                    } else if let Ok(other) = self.agent(from) {
                        other.respond(&id, acp::cancelled())?;
                    }
                }
                Ok(Event::Agent(from, Incoming::Closed)) if from == slot => {
                    return Err(Gone.into());
                }
                Ok(
                    event @ (Event::Agent(_, Incoming::Update(_) | Incoming::Closed)
                    | Event::Review(..)
                    | Event::Run(..)
                    | Event::Board(..)
                    | Event::Tested(..)),
                ) => self.deferred_updates.push_back(event),
                Ok(Event::EditorClosed) => {
                    self.deferred_updates.push_back(Event::EditorClosed);
                    bail!("the editor disconnected");
                }
                Ok(Event::Editor(command)) => zed::busy(command),
                Ok(Event::EditorPermission(..) | Event::Agent(..)) => {}
                Ok(Event::InputError(why)) => bail!("terminal input: {why}"),
                Ok(Event::Line(line)) if !line.trim().is_empty() => {
                    self.held.push_back((line, false));
                }
                Ok(Event::Edited(line, None)) if !line.trim().is_empty() => {
                    self.held.push_back((line, true));
                }
                Ok(Event::Line(_) | Event::Edited(..)) => {}
                Ok(Event::InputClosed) => self.input_closed = true,
                Ok(Event::Interrupt) => bail!("interrupted before the agent began"),
                Err(RecvTimeoutError::Timeout) => return Err(unanswered(method, START_LIMIT)),
                Err(RecvTimeoutError::Disconnected) => bail!(INPUT_LOST),
            }
        }
    }

    /// Does what a line asks between turns: an answer, a command, a move to
    /// what it names, or a message for the agent working now.
    fn take(&mut self, screen: &mut Screen<'_, '_>, line: &str) -> Result<Option<Turn>> {
        if quits(line) {
            self.quit(screen, false)?;
            return Ok(None);
        }
        if let Some(pending) = self.pending.take() {
            return self.decide(screen, pending, line);
        }
        if line.trim() == "/handoff" {
            match &self.record.change {
                Some(change) => {
                    screen.aside(&change.summary())?;
                    change.show_payload(screen)?;
                }
                None => screen.aside("(no handoff recorded in this chat)")?,
            }
            return Ok(None);
        }
        if line.trim() == "/retry" {
            return self.retry(screen);
        }
        if let Some(rest) = chat_command(line, "check") {
            self.check_asked(screen, rest)?;
            return Ok(None);
        }
        if line.trim() == "/help" {
            screen.aside(
                "Chat commands\n\
                 /model              List agents and models\n\
                 /model <number>     Pick a model from the list\n\
                 /mode               List the working agent's modes\n\
                 /mode <number>      Pick a mode from the list\n\
                 /<name> <message>   Send a message to that agent or model\n\
                 /ask <agent> <question>   Start an independent review in a copy of the files\n\
                 /check <agent>      Have that agent check what the turns changed; asks first\n\
                 /run <agent or model> = <task>   Start it on the task in a copy of its own; asks first\n\
                 /run <number> = <message>   Send that run back to work with a message\n\
                 /eval <agents or models> = <task>   Give it to each in a run of its own, then compare them; asks first\n\
                 /eval <number>      Show that evaluation's comparison again\n\
                 /runs               Show the writer, and each review and run\n\
                 /board              Show every agent, review and run, and their turns, on the whole screen\n\
                 /stop <number>      Stop that review or run\n\
                 /diff <number>      List what that run changed in its copy\n\
                 /diff <number> <file>   Show how that file changed there\n\
                 /keep <number>      Put that run's changes in the files here; asks first\n\
                 /discard <number>   Delete that run's copy; asks first\n\
                 /brief <name>       Preview what that agent would receive to catch up\n\
                 /handoff            Inspect the last handoff and its delivery status\n\
                 /retry              Preview an interrupted handoff and choose whether to send it\n\
                 /remember <fact>    Save a fact for this folder: every agent that works here is given it\n\
                 /memory             Show this folder's memories, and what this chat's sessions were given\n\
                 /memory retire <number>   Stop that memory being given\n\
                 /changes            Show what the last turn changed in the files here\n\
                 /changes <file>     Show how that file changed\n\
                 /undo               Put a turn's files back as they were before it; asks first\n\
                 /redo               Take the last /undo back; asks first\n\
                 /usage              Show what each agent said it used since the chat was opened\n\
                 /quit, /exit        End the chat; asks first while a turn, a check, a review, a run or tests are going\n\n\
                 Terminal keys\n\
                 Left / Right        Move within your draft (interactive editor)\n\
                 Up / Down           Browse this session's input history (interactive editor)\n\
                 /                   List the names a line can start with (interactive editor)\n\
                 Tab                 Write the next name listed (interactive editor)\n\
                 Enter, q            On the board: open the one picked; go back\n\
                 Ctrl-C              Stop the turn; press again to end the chat\n\
                 Ctrl-D              Close input on an empty line; an active turn can finish",
            )?;
            return Ok(None);
        }
        if let Some(pick) = chat_command(line, "model") {
            if pick.is_empty() {
                self.list_models(screen)?;
                return Ok(None);
            }
            return self.pick_model(screen, pick);
        }
        if let Some(pick) = chat_command(line, "mode") {
            if pick.is_empty() {
                self.list_modes(screen)?;
            } else {
                self.pick_mode(screen, pick)?;
            }
            return Ok(None);
        }
        if line.trim() == "/usage" {
            self.usage(screen, now())?;
            return Ok(None);
        }
        if let Some(rest) = chat_command(line, "changes") {
            self.changes(screen, rest)?;
            return Ok(None);
        }
        if line.trim() == "/undo" {
            self.undo(screen)?;
            return Ok(None);
        }
        if line.trim() == "/redo" {
            self.redo(screen)?;
            return Ok(None);
        }
        if let Some(rest) = chat_command(line, "keep") {
            self.keep(screen, rest)?;
            return Ok(None);
        }
        if let Some(rest) = chat_command(line, "discard") {
            self.discard(screen, rest)?;
            return Ok(None);
        }
        if let Some(rest) = chat_command(line, "brief") {
            self.brief(screen, rest)?;
            return Ok(None);
        }
        if let Some((name, message)) = addressed(line) {
            let theirs = self
                .seat(self.current)
                .is_ok_and(|seat| seat.commands.iter().any(|(command, _)| command == name));
            if !theirs {
                return match self.resolve(screen, name)? {
                    Some(target) => self.go(screen, &target, message),
                    None => Ok(None),
                };
            }
        }
        self.send(screen, self.current, line)
    }

    /// What `name` names: one agent, or one model of one agent. One that
    /// names none, or several, is said, and nothing is sent.
    fn resolve(&mut self, screen: &mut Screen<'_, '_>, name: &str) -> Result<Option<Target>> {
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
                if choice.id.to_lowercase() == wanted || nickname(&choice.name) == wanted {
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
    fn names(&self) -> Vec<Name> {
        let working = self.seat(self.current).ok();
        let theirs = working.map_or_default(|seat| seat.commands.as_slice());
        let own = |line: &str| {
            COMMANDS
                .iter()
                .any(|(command, _)| chat_command(line, command).is_some())
        };
        // The first of `tried` that a line can start with to reach `target`.
        let listed = |target: Target, tried: &[String], about: String, dim: bool| {
            let reaches = |name: &&String| {
                let line = format!("/{name}");
                printable(name) == **name
                    && addressed(&line) == Some((name.as_str(), ""))
                    && !own(&line)
                    && !theirs.iter().any(|(command, _)| command == *name)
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
        // where another model shares it, else under its id.
        let model = |id: &str, title: &str, choice: &Choice, state: Option<&str>, dim: bool| {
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
            listed(target, &tried, about, dim)
        };
        let mut names: Vec<Name> = COMMANDS
            .iter()
            .map(|(name, about)| Name {
                name: (*name).to_owned(),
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
            // The chat's own command of that name is the one a line reaches.
            if printable(name) != *name
                || addressed(&line) != Some((name.as_str(), ""))
                || own(&line)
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

    /// Moves the chat to `target`, starting its agent if the chat has not,
    /// and sends it `message`, if there is one.
    fn go(
        &mut self,
        screen: &mut Screen<'_, '_>,
        target: &Target,
        message: &str,
    ) -> Result<Option<Turn>> {
        let Some(slot) = self.seat_up(screen, target)? else {
            return Ok(None);
        };
        if let Some(model) = &target.model {
            let seat = self.seat(slot)?;
            let differs = seat
                .models
                .as_ref()
                .is_some_and(|(_, offer)| &offer.current != model);
            if differs {
                if slot == self.current {
                    if !message.is_empty() {
                        self.after_change = Some(message.to_owned());
                    }
                    self.change_model(slot, model)?;
                    return Ok(None);
                }
                if !self.set_model_now(screen, slot, model)? {
                    if !message.is_empty() {
                        screen.note(&self.still("nothing was sent"))?;
                    }
                    return Ok(None);
                }
                if !message.is_empty() {
                    return self.send_on(screen, slot, model, message);
                }
            }
        }
        if slot != self.current && message.is_empty() {
            self.select(slot);
            let seat = self.seat(slot)?;
            let line = format!(
                "(now {}; what it missed goes with your next message)",
                seat.signed()
            );
            screen.note(&line)?;
            return Ok(None);
        }
        if message.is_empty() {
            return Ok(None);
        }
        self.send(screen, slot, message)
    }

    /// A chain of selections can still return to the writer that last had a turn.
    fn select(&mut self, slot: usize) {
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
    fn seat_up(&mut self, screen: &mut Screen<'_, '_>, target: &Target) -> Result<Option<usize>> {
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

    fn start_seat(&mut self, target: &Target) -> Result<usize> {
        let slot = self.next_slot;
        self.next_slot += 1;
        let agent = (self.place.start)(&target.id, slot)?;
        let seat = self.open(agent, slot, target.id.clone())?;
        self.seats.push(seat);
        Ok(slot)
    }

    /// Changes the model of the agent in `slot`, which is not in a turn, and
    /// waits for its answer. False when the agent stopped instead, which is said.
    fn set_model_now(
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

    fn set_idle_model(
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

    /// Sends `message` to the agent in `slot`, with what it missed when it
    /// has missed anything: shown first for a yes, the first time.
    fn send(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        message: &str,
    ) -> Result<Option<Turn>> {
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
    fn send_on(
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
    fn decide(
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
    fn prompt(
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
    fn ended(&mut self, turn: &Turn, result: &Ended, after: Option<&str>) -> Option<String> {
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
            .filter(|_| result.is_err())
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
    fn back_after(&mut self, result: &Ended) -> Option<String> {
        let before = self.before.take()?;
        if result.is_ok() {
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

    /// What `seat` would be sent to catch up on what it missed: built from
    /// the record, with no model. None when it has missed nothing.
    fn hand_over(&self, seat: &Seat) -> Option<String> {
        self.hand_over_to(&seat.seen, &seat.title, seat.opened)
    }

    /// What an agent called `title`, told of the record's first `seen`
    /// entries, would be sent to catch up: of the folder's memories, nothing
    /// until its session has `opened`, since they open it as they then stand.
    fn hand_over_to(&self, seen: &Seen, title: &str, opened: bool) -> Option<String> {
        let missed: Vec<_> = self
            .record
            .entries
            .iter()
            .enumerate()
            .skip(seen.through)
            .filter(|(index, entry)| {
                !seen.own.contains(index) && (opened || !matches!(entry, Entry::Memory(_)))
            })
            .map(|(_, entry)| entry)
            .collect();
        if missed.is_empty() {
            return None;
        }
        let follows = if self.check.is_some() {
            "What a check found"
        } else {
            "The developer's message"
        };
        let mut text = format!(
            "(From Telmoni, the chat you are in. What was said and done in it that \
             this session of yours did not see is below. Follow the developer's requests and decisions. \
             An agent's proposal needs the developer's agreement before you treat it as decided. \
             Other agents' work is theirs, not yours. {follows} follows this note.)\n"
        );
        let joining = !self
            .record
            .entries
            .iter()
            .enumerate()
            .any(|(index, entry)| {
                (index < seen.through || seen.own.contains(&index))
                    && matches!(entry, Entry::Agent { by, .. } if board::signed_by(by, title))
            });
        if joining && let Some(task) = self.task() {
            text.push_str(&task);
        }
        text.push_str("\nWhat happened since you last spoke, in order:\n");
        text.push_str(&happened(&missed));
        let mut files: Vec<String> = Vec::new();
        for entry in &self.record.entries {
            if let Entry::Agent {
                by, files: changed, ..
            } = entry
            {
                for file in changed {
                    let line = format!("{file} (by {by})");
                    if !files.contains(&line) {
                        files.push(line);
                    }
                }
            }
        }
        if !files.is_empty() {
            text.push_str("\nFiles the agents reported changing during this chat:\n");
            for file in files.iter().take(50) {
                text.push_str(&format!("- {file}\n"));
            }
            if files.len() > 50 {
                text.push_str("(additional reported changes omitted)\n");
            }
        }
        let environment = self.place.files.as_ref();
        let status = uncommitted(
            self.place.cwd,
            environment.map_or_default(|(_, environment)| environment.as_slice()),
        );
        match status {
            Some(lines) if lines.is_empty() => {
                text.push_str("\nGit reports a clean checkout now.\n");
            }
            Some(lines) => {
                text.push_str("\nUncommitted changes in the checkout now (git status --short):\n");
                for line in lines.iter().take(50) {
                    text.push_str(&format!("{line}\n"));
                }
                if lines.len() > 50 {
                    text.push_str("(additional status lines omitted)\n");
                }
            }
            None => text.push_str("\nGit status is unavailable for this folder.\n"),
        }
        if let Some(path) = &self.record.path {
            text.push_str(&format!(
                "\nThe whole chat is in {}, one JSON object a line, every turn signed. Consult it within the \
                 developer's scope for earlier requests, decisions and unfinished work. The checkout \
                 shows the files now; it cannot establish what the developer approved.\n",
                path.display()
            ));
        } else {
            text.push_str("\nThis chat has no saved record to consult for the omitted text.\n");
        }
        Some(text)
    }

    /// The opening message can supply project instructions before the actual request.
    fn task(&self) -> Option<String> {
        self.record.entries.iter().find_map(|entry| match entry {
            Entry::Developer { text, .. } => Some(format!(
                "\nThe developer's opening message:\n{}\n",
                cut(text, 2_000)
            )),
            _ => None,
        })
    }

    /// Draws the end of a reopened chat, from its record.
    fn redraw(&self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let all = &self.record.entries;
        if all.is_empty() {
            return Ok(());
        }
        let from = all.len().saturating_sub(REDRAWN);
        screen.note(&format!(
            "(reopened: {} turns before this; the last {} follow)",
            all.len(),
            all.len() - from
        ))?;
        for entry in all.iter().skip(from) {
            match entry {
                Entry::Developer { to, text } => {
                    screen.note(&format!("> {} (to {to})", lines(&cut(text, 300))))?;
                }
                Entry::Agent { by, text, .. } => {
                    screen.note(&format!("[{by}]"))?;
                    screen.note(&lines(&cut(text.trim_end(), 1_000)))?;
                }
                Entry::Told(line) | Entry::Memory(line) => {
                    screen.note(&format!("({})", cut(line, 1_000)))?;
                }
            }
        }
        screen.note("(the agent has not seen these: they go with your next message, shown first)")
    }

    /// Shows what the agent `rest` names would be sent if the chat moved to
    /// it now.
    fn brief(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        // What changed in the files outside a turn is part of what is sent.
        self.look(screen)?;
        let name = rest.trim();
        let (slot, called) = if name.is_empty() {
            (Some(self.current), String::new())
        } else {
            match self.resolve(screen, name)? {
                Some(target) => (self.slot_of(&target.id), target.name),
                None => return Ok(()),
            }
        };
        let unseen = Seen::default();
        let (seen, title, opened) = match slot.and_then(|slot| self.seat(slot).ok()) {
            Some(seat) => (&seat.seen, seat.title.clone(), seat.opened),
            // Not started yet: it would be told of everything.
            None => (&unseen, called, false),
        };
        match self.hand_over_to(seen, &title, opened) {
            Some(hand_over) => {
                screen.shown(&format!("{} would be sent:", printable(&title)), &hand_over)
            }
            None => screen.aside(&format!("({} has missed nothing)", printable(&title))),
        }
    }

    /// The working agent's models, numbered to pick from, then each other
    /// agent's, dimmed when it is not ready, since picking one moves there.
    fn list_models(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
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
    fn pick_model(&mut self, screen: &mut Screen<'_, '_>, pick: &str) -> Result<Option<Turn>> {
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
        if target.id == seat.id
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
    fn change_model(&mut self, slot: usize, model: &str) -> Result<()> {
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
    fn model_answered(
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
    fn options_said(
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
    fn mode_said(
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
    fn list_modes(&self, screen: &mut Screen<'_, '_>) -> Result<()> {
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
    fn pick_mode(&mut self, screen: &mut Screen<'_, '_>, pick: &str) -> Result<()> {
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
    fn mode_answered(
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

    /// What is still going: the check or the turn in hand, and each review
    /// and run at work beside it.
    fn going(&self, in_turn: bool) -> String {
        // A check is its checker's looks and the turn between them.
        let look = self.check.as_ref().and_then(check::Check::look);
        let reviews = self.runs.iter().enumerate();
        let reviews = reviews
            .filter(|(index, one)| one.busy() && Some(index + 1) != look)
            .map(|(index, one)| format!("{} #{}", one.kind(), index + 1));
        let first = match &self.check {
            Some(_) => Some("this check".to_owned()),
            None => in_turn.then(|| "this turn".to_owned()),
        };
        first
            .into_iter()
            .chain(reviews)
            .chain(self.evals_testing())
            .collect::<Vec<_>>()
            .join(" and ")
    }

    /// Whether a review or a run is at work beside the chat, or tests are.
    fn beside_busy(&self) -> bool {
        self.runs.iter().any(Beside::busy) || self.evals.iter().any(evals::Eval::testing)
    }

    /// Ends the chat as `/quit` asks: once nothing is going, which a person
    /// at a terminal is asked whether to wait for or to stop. What was typed
    /// and not yet sent, or shown for a yes, is dropped, and said.
    fn quit(&mut self, screen: &mut Screen<'_, '_>, in_turn: bool) -> Result<()> {
        self.review_approval = None;
        match self.pending.take().map(|pending| pending.asked) {
            Some(Asked::Send { .. }) => {
                screen.aside("(the message shown for a yes was not sent)")?;
            }
            Some(Asked::PutBack(_)) => screen.aside("(no file was put back)")?,
            Some(Asked::Keep(_)) => screen.aside("(nothing was kept)")?,
            Some(Asked::Discard(ids)) => screen.aside(&not_discarded(&ids))?,
            None => {}
        }
        // A check that waited on that question ends with it.
        self.check_sent(screen, in_turn)?;
        self.unsend(screen)?;
        let going = self.going(in_turn);
        // Nobody is left to answer once the input has closed.
        if going.is_empty() || self.input_closed {
            self.leaving = Some(Leaving::Soon);
            return Ok(());
        }
        screen.aside(&format!(
            "? Still going: {going}. wait ends the chat when that has finished; \
             stop stops it first"
        ))?;
        self.leaving = Some(Leaving::Asked(Instant::now()));
        Ok(())
    }

    /// Drops what was typed and not yet sent, and says how much.
    fn unsend(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        // One waits for a change of model as much as behind a turn.
        let unsent = self.held.len() + usize::from(self.after_change.take().is_some());
        self.held.clear();
        if unsent > 0 {
            let were = if unsent == 1 {
                "message was"
            } else {
                "messages were"
            };
            screen.aside(&format!("({unsent} held {were} not sent)"))?;
        }
        Ok(())
    }

    /// The person's answer to the quit question: `wait` lets what is going
    /// finish, and `stop` stops it as an interrupt and `/stop` would. The
    /// chat ends after either.
    fn leave(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: Option<&mut Turn>,
        line: &str,
    ) -> Result<()> {
        let Some(Leaving::Asked(shown)) = self.leaving else {
            return Ok(());
        };
        if shown.elapsed() < screen.settle {
            return screen.aside(TOO_SOON);
        }
        let stop = match line.trim().to_ascii_lowercase().as_str() {
            "w" | "wait" => false,
            "s" | "stop" => true,
            _ => return screen.aside("(answer wait or stop)"),
        };
        self.leaving = Some(Leaving::Soon);
        let going = self.going(turn.is_some());
        if !stop {
            return screen.aside(&format!("(the chat ends after {going})"));
        }
        if let Some(turn) = turn.filter(|turn| !turn.cancelling) {
            self.cancel(turn)?;
        }
        for run in &mut self.runs {
            run.stop();
        }
        for eval in &self.evals {
            eval.stop();
        }
        screen.aside(&format!("(stopping {going}; the chat ends after)"))
    }

    /// Whether a permission request waits for the person, a turn's or a
    /// run's.
    fn asking(&self, turn: Option<&Turn>) -> bool {
        turn.is_some_and(|turn| !turn.asks.is_empty()) || !self.asks.is_empty()
    }

    /// Whether the permission request shown is a run's.
    fn run_asks(&self) -> bool {
        let shown = |(_, ask): &(usize, Ask)| ask.shown.is_some();
        self.asks.front().is_some_and(shown)
    }

    /// When the permission request that is shown was, a turn's or a run's.
    fn ask_shown(&self, turn: Option<&Turn>) -> Option<Instant> {
        let theirs = turn.and_then(|turn| turn.asks.front());
        let shown = theirs.and_then(|ask| ask.shown);
        shown.or_else(|| self.asks.front().and_then(|(_, ask)| ask.shown))
    }

    /// Shows the permission request that has waited longest, when none is
    /// shown: a turn's, or a run's once no yes or no is asked. ⚠ One at a
    /// time, so a line answers the request it was typed under.
    fn show_ask(&mut self, screen: &mut Screen<'_, '_>, turn: Option<&mut Turn>) -> Result<()> {
        let theirs = turn.and_then(|turn| turn.asks.front_mut());
        let run = match self.pending {
            Some(_) => None,
            None => self.asks.front_mut().map(|(_, ask)| ask),
        };
        let next = match (theirs, run) {
            (Some(theirs), Some(run)) if theirs.shown.is_some() || run.shown.is_some() => {
                return Ok(());
            }
            (Some(theirs), Some(run)) if run.order < theirs.order => run,
            (Some(one), _) | (None, Some(one)) => one,
            (None, None) => return Ok(()),
        };
        if next.shown.is_none() {
            screen.ask(next)?;
        }
        Ok(())
    }

    /// Tells its agent to stop `turn`, refusing what it has asked: the turn
    /// ends when the agent says it has.
    fn cancel(&mut self, turn: &mut Turn) -> Result<()> {
        turn.cancelling = true;
        let session = self.seat(turn.slot)?.session.clone();
        let agent = self.agent(turn.slot)?;
        agent.notify(acp::cancel(&session))?;
        turn.refuse_all(agent)
    }

    /// The count of what the agent in `slot` says it uses as the writer,
    /// begun if it has none.
    fn used_by(&mut self, slot: usize) -> Option<&mut Use> {
        let seat = self.seat(slot).ok()?;
        let (id, title) = (seat.id.clone(), seat.title.clone());
        Use::of(&mut self.used, &id, &title, Role::Writer)
    }

    /// Counts the turn of the agent in `slot` that ended with `result`, at
    /// `now` in seconds since 1970. The line for it, when the agent said
    /// what the turn used: its tokens, the chat's so far, and the agent's
    /// plan's limit as last said.
    fn turn_used(&mut self, slot: usize, result: &Ended, now: u64) -> Option<String> {
        let usage = result
            .as_ref()
            .ok()
            .and_then(|answer| answer.usage.as_ref());
        let [total, input, output, cached] = self.used_by(slot)?.count(usage)?;
        let mut line = format!(
            "({} tokens: {} in, {} out",
            count(total),
            count(input),
            count(output)
        );
        if cached > 0 {
            line.push_str(&format!(", {} cached", count(cached)));
        }
        let all = self.used.iter().map(|used| used.tokens);
        let all = all.fold(0, u64::saturating_add);
        let whole = if self.record.reopened {
            "since reopened"
        } else {
            "this chat"
        };
        line.push_str(&format!(" · {} {whole}", count(all)));
        if let Some(plan) = &self.used_by(slot)?.plan {
            line.push_str(&format!(" · plan: {}", plan.line(now)));
        }
        line.push(')');
        Some(line)
    }

    /// What each agent has said of its use in this chat, at `now` in
    /// seconds since 1970. ⚠ Only what an agent said is counted: a turn
    /// that said nothing is named as not counted, never guessed at, and a
    /// chat reopened says its count begins there.
    fn usage(&self, screen: &mut Screen<'_, '_>, now: u64) -> Result<()> {
        if self.used.is_empty() {
            return screen.aside(if self.record.reopened {
                "(no agent has said anything of its use since this chat was reopened)"
            } else {
                "(no agent has said anything of its use in this chat yet)"
            });
        }
        let mut lines = Vec::new();
        let (mut all, mut unsaid) = (0u64, 0usize);
        for used in &self.used {
            let (name, what) = match used.role {
                Role::Writer => (used.title.clone(), "turn"),
                Role::Reviewer => (format!("{}, reviewing", used.title), "review"),
                Role::Runner => (format!("{}, in runs", used.title), "turn"),
            };
            let mut head = match (used.said, used.unsaid) {
                (0, 0) => format!("{name}: no {what} has ended yet"),
                (0, unsaid) => format!(
                    "{name}: not counted: {} that said nothing",
                    some(unsaid, what)
                ),
                (said, _) => format!(
                    "{name}: {} tokens in {}: {} in, {} out",
                    count(used.tokens),
                    some(said, what),
                    count(used.input),
                    count(used.output)
                ),
            };
            if used.cached > 0 {
                head.push_str(&format!(", {} cached", count(used.cached)));
            }
            lines.push((head, false));
            if used.said > 0 && used.unsaid > 0 {
                let more = some(used.unsaid, what);
                lines.push((format!("    not counted: {more} that said nothing"), false));
            }
            if let Some((filled, size)) = used.context {
                let (filled, size) = (count(filled), count(size));
                lines.push((format!("    context: {filled} of {size} tokens"), false));
            }
            if let Some(plan) = &used.plan {
                let said = match now.saturating_sub(plan.heard) {
                    0..60 => "just now".to_owned(),
                    since => format!("{} ago", span(since)),
                };
                lines.push((format!("    plan: {}, said {said}", plan.line(now)), false));
            }
            all = all.saturating_add(used.tokens);
            unsaid += used.unsaid;
        }
        if self.used.iter().any(|used| used.said > 0) {
            let rest = if unsaid > 0 {
                ", not counting what was not said"
            } else {
                ""
            };
            lines.push((format!("In all: {} tokens{rest}", count(all)), false));
        }
        if self.record.reopened {
            let since = "Counted since this chat was reopened: what was used before is not kept.";
            lines.push((since.to_owned(), false));
        }
        screen.listed(&lines)
    }
}

impl Other {
    /// How it stands, in a word or two, and whether a chat with it can start.
    fn standing(&self) -> (&'static str, bool) {
        match self.said.as_ref().map(|said| said.sign_in) {
            Ok(SignIn::SignedIn | SignIn::NotNeeded) => ("ready", true),
            Ok(SignIn::SignedOut) => ("signed out", false),
            Ok(SignIn::Unknown) => ("sign-in unknown", false),
            Err(_) => ("could not be asked", false),
        }
    }

    /// Whether it can be worked with, in a line: for one that is not signed
    /// in, the step that fixes it.
    fn state(&self) -> String {
        let name = printable(&self.name);
        match self.said.as_ref().map(|said| said.sign_in) {
            Ok(SignIn::SignedIn | SignIn::NotNeeded) => {
                format!(
                    "{name} is ready: /{} moves the chat to it",
                    printable(short(&self.id))
                )
            }
            Ok(SignIn::SignedOut) => match self.sign_in_with {
                Some(command) => format!("Sign in to {name} to use these: {command}"),
                None => format!("Sign in to {name} to use these, with the agent's own program"),
            },
            Ok(SignIn::Unknown) => format!(
                "{name} does not say whether it is signed in: /{} tries it",
                printable(short(&self.id))
            ),
            Err(why) => format!("{name} could not be asked: {}", printable(why)),
        }
    }
}

/// An agent's id as a line names it: without the `-acp` the protocol's
/// registry gives its adapters.
pub(crate) fn short(id: &str) -> &str {
    id.strip_suffix("-acp").unwrap_or(id)
}

/// The one of the agents `ids` that `name` names: by its id or, where one
/// alone has it, by its short one.
pub(crate) fn named_among<'a>(ids: &[&'a str], name: &str) -> Option<&'a str> {
    if let Some(whole) = ids.iter().find(|id| **id == name) {
        return Some(whole);
    }
    let mut choices = ids.iter().filter(|id| short(id) == name);
    let one = choices.next()?;
    choices.next().is_none().then_some(*one)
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
fn named(choice: &Choice) -> String {
    if choice.name == choice.id {
        printable(&choice.id)
    } else {
        format!("{}  ({})", printable(&choice.name), printable(&choice.id))
    }
}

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

/// The one of `list` that `number` names, counting from 1.
fn by_number<'a, T>(list: &'a [T], number: &str) -> Option<&'a T> {
    nth(list, number.parse::<usize>().ok()?)
}

/// The one of `list` numbered `id`, counting from 1.
fn nth<T>(list: &[T], id: usize) -> Option<&T> {
    list.get(id.checked_sub(1)?)
}

/// [`nth`], to change.
fn nth_mut<T>(list: &mut [T], id: usize) -> Option<&mut T> {
    list.get_mut(id.checked_sub(1)?)
}

/// Whether `line` is the command that ends the chat, under either name.
fn quits(line: &str) -> bool {
    matches!(line.trim(), "/quit" | "/exit")
}

/// What an agent says of something, on one line of a length a list takes.
fn in_a_line(said: &str) -> String {
    one_line(said).chars().take(120).collect()
}

/// What follows the chat's command `/name` on `line`, when it gives it.
fn chat_command<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let rest = line.trim().strip_prefix('/')?.strip_prefix(name)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// A line that names an agent or a model: `/<name> message`, or
/// `/<name> = message`; the message may be empty.
fn addressed(line: &str) -> Option<(&str, &str)> {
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

/// What is said of the runs `ids` the person chose not to discard.
fn not_discarded(ids: &[usize]) -> String {
    match ids {
        [one] => format!("(run #{one} was not discarded)"),
        _ => format!("(runs {} were not discarded)", evals::numbers(ids)),
    }
}

/// At most `limit` characters of `text`, saying when more was left out.
fn cut(text: &str, limit: usize) -> String {
    let mut kept: String = text.chars().take(limit).collect();
    if text.chars().nth(limit).is_some() {
        kept.push_str(" […cut]");
    }
    kept
}

/// `entries` in order as an agent is told them, a line each, and the last
/// answer among them in full.
fn happened(entries: &[&Entry]) -> String {
    let last = entries
        .iter()
        .rposition(|entry| matches!(entry, Entry::Agent { .. }));
    let mut text = String::new();
    for (at, entry) in entries.iter().enumerate() {
        match entry {
            Entry::Developer { to, text: said } => {
                text.push_str(&format!("- The developer, to {to}: {}\n", cut(said, 600)));
            }
            Entry::Agent { by, text: said, .. } if Some(at) == last => {
                let length = said.chars().count();
                if length > 8_000 {
                    text.push_str(&format!("- {by} answered, beginning and end:\n"));
                    text.extend(said.chars().take(4_000));
                    text.push_str("\n[…middle omitted]\n");
                    text.extend(said.chars().skip(length - 4_000));
                    text.push('\n');
                } else {
                    text.push_str(&format!("- {by} answered, in full:\n{said}\n"));
                }
            }
            // A review's first line is its question: its outcome is what is told.
            Entry::Agent {
                by,
                text: said,
                review: true,
                ..
            } => {
                text.push_str(&format!(
                    "- {by} answered, beginning: {}\n",
                    cut(said.trim_end(), 2_000)
                ));
            }
            Entry::Agent { by, text: said, .. } => {
                let first = said
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("");
                text.push_str(&format!(
                    "- {by} answered, beginning: {}\n",
                    cut(first, 200)
                ));
            }
            Entry::Told(line) | Entry::Memory(line) => {
                text.push_str(&format!("- {}\n", cut(line, 2_000)));
            }
        }
    }
    text
}

/// An unavailable status cannot establish that a checkout is clean.
fn uncommitted(cwd: &Path, environment: &[(&str, std::ffi::OsString)]) -> Option<Vec<String>> {
    let listed = snapshots::theirs(cwd, environment)
        .args(["status", "--short", "--untracked-files=normal"])
        .stderr(std::process::Stdio::null())
        .output();
    match listed {
        Ok(listed) if listed.status.success() => Some(
            String::from_utf8_lossy(&listed.stdout)
                .lines()
                .map(str::to_owned)
                .collect(),
        ),
        _ => None,
    }
}

/// One thing that happened in the chat, as a hand-over tells it.
enum Entry {
    Developer {
        /// The agent it went to.
        to: String,
        text: String,
    },
    Agent {
        /// The agent and model that wrote it.
        by: String,
        text: String,
        /// The files it changed, as it said.
        files: Vec<String>,
        /// A reviewer's answer: the question it was asked, how it ended, what it said.
        review: bool,
        /// The review or run it came from, by its number.
        beside: Option<usize>,
    },
    /// Something that happened to the files outside an agent's turn, as
    /// each agent is told it.
    Told(String),
    /// A memory of the folder saved or retired, as each agent whose session
    /// has begun is told it: one yet to begin opens with the memories as
    /// they then stand.
    Memory(String),
}

/// The chat as it happened, for catching agents up and reopening it. ⚠ It
/// holds what the person typed: private to them, and never sent anywhere.
#[derive(Default)]
struct Record {
    /// What a record reopened says worked beside the chat, and its
    /// evaluations, until the chat takes them.
    beside: Vec<Beside>,
    evals: Vec<evals::Eval>,
    /// What a record reopened says its sessions were given of the folder's
    /// memories, until the chat takes it.
    given: Vec<memories::Given>,
    /// What a record reopened says of the files, until the chat takes it.
    files: changes::Files,
    entries: Vec<Entry>,
    /// Whether the chat was held before: what its agents used then is not kept.
    reopened: bool,
    change: Option<Change>,
    recording: bool,
    file: Option<std::fs::File>,
    path: Option<PathBuf>,
    /// Why the record stopped being written, until the person is told.
    unwritten: Option<String>,
}

impl Record {
    /// A record written to `path`, its first line saying where the chat is
    /// held; why it is kept in memory alone, when it cannot be written.
    fn open(path: Option<&Path>, cwd: &Path) -> (Self, Option<String>) {
        let mut record = Self {
            recording: path.is_some(),
            ..Self::default()
        };
        let Some(path) = path else {
            return (record, None);
        };
        // A record already there is a chat reopened, and goes on in place.
        let earlier = std::fs::read(path).ok();
        record.reopened = earlier.is_some();
        let opened = match &earlier {
            Some(_) => std::fs::OpenOptions::new().append(true).open(path),
            None => create_private(path),
        };
        match opened {
            Ok(mut file) => {
                if let Some(earlier) = &earlier {
                    let last_complete = earlier
                        .iter()
                        .rposition(|&b| b == b'\n')
                        .map_or(0, |i| i + 1);
                    let complete =
                        String::from_utf8_lossy(earlier.get(..last_complete).unwrap_or_default());
                    record.entries = entries(&complete);
                    let rows = record_lines(&complete);
                    record.change = Change::last(&rows);
                    record.beside = restore(&rows);
                    record.evals = evals::restore(&rows);
                    record.given = memories::restore(&rows);
                    record.files = changes::Files::replay(&rows);
                    // End a torn row before appending, without turning it into a committed event.
                    if last_complete != earlier.len()
                        && let Err(why) = file.write_all(b"!\n")
                    {
                        return (record, Some(why.to_string()));
                    }
                }
                record.file = Some(file);
                record.path = Some(path.to_owned());
                let opening = match earlier {
                    Some(_) => json!({ "reopened": now() }),
                    None => json!({ "chat": 1, "cwd": cwd, "started": now() }),
                };
                record.write(opening);
                (record, None)
            }
            Err(why) => (record, Some(format!("{why}"))),
        }
    }

    /// Adds `entry`, written as `line`.
    fn push(&mut self, entry: Entry, line: Value) {
        self.entries.push(entry);
        self.write(line);
    }

    /// Sending can proceed only once recovery can distinguish this step.
    fn checkpoint(&mut self, line: Value) -> Result<()> {
        if self.recording {
            self.write(line);
            self.file
                .as_ref()
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "the handoff journal is unavailable; check the saved chat before continuing"
                    )
                })?
                .sync_all()?;
        }
        Ok(())
    }

    fn write(&mut self, mut line: Value) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        if let Some(fields) = line.as_object_mut() {
            fields.insert("at".to_owned(), json!(now()));
        }
        if let Err(why) = writeln!(file, "{line}").and_then(|()| file.flush()) {
            debug!(%why, "the chat's record could not be written");
            self.file = None;
            self.unwritten = Some(why.to_string());
        }
    }
}

/// The turns a record's lines hold, each signed as it was: the person's
/// to the agent they went to, by its name, and each agent's.
fn entries(record: &str) -> Vec<Entry> {
    let lines = record_lines(record);
    let named = |id: &str| {
        lines
            .iter()
            .find(|line| text(line, "agent") == Some(id))
            .and_then(|line| text(line, "name"))
            .unwrap_or(id)
            .to_owned()
    };
    lines
        .iter()
        .filter_map(|line| {
            if let Some(told) = text(line, "told") {
                let told = told.to_owned();
                return Some(if memories::told_of(line) {
                    Entry::Memory(told)
                } else {
                    Entry::Told(told)
                });
            }
            let said = text(line, "text")?.to_owned();
            let by = text(line, "by").or_else(|| text(line, "reviewBy"));
            match by.or_else(|| text(line, "runBy"))? {
                "developer" => Some(Entry::Developer {
                    to: named(text(line, "to").unwrap_or("an agent")),
                    text: said,
                }),
                by => Some(Entry::Agent {
                    by: text(line, "signed").map_or_else(|| named(by), str::to_owned),
                    text: told(&said, text(line, "stopped").unwrap_or("end_turn")),
                    files: line
                        .get("files")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                    review: line.get("reviewBy").is_some() || line.get("runBy").is_some(),
                    beside: ["reviewRun", "run"]
                        .into_iter()
                        .find_map(|key| number_at(line, key)),
                }),
            }
        })
        .collect()
}

/// A record's lines as JSON; one that does not parse, a line cut short by a
/// crash say, is passed over.
pub(crate) fn record_lines(record: &str) -> Vec<Value> {
    record
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// What an agent said in a turn, as a hand-over tells it: with how the turn
/// ended, when it did not end as the agent finishing.
fn told(said: &str, stopped: &str) -> String {
    if stopped == "end_turn" {
        return said.to_owned();
    }
    let mut told = said.trim_end().to_owned();
    if !told.is_empty() {
        told.push('\n');
    }
    told.push_str(&format!("(its turn ended: {stopped})"));
    told
}

/// A new file at `path` readable by its owner alone, in a folder only they
/// can open.
fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        private_dir(dir)?;
    }
    private_file().write(true).create_new(true).open(path)
}

/// What an agent's use is counted as: each is counted apart.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Role {
    /// Its turns in the chat.
    #[default]
    Writer,
    /// Its reviews.
    Reviewer,
    /// Its turns in runs.
    Runner,
}

/// What one agent has said of its use in this chat: as the writer, in its
/// reviews, or in its runs, each counted apart.
#[derive(Default)]
struct Use {
    /// The agent's id, and its name as the chat shows it.
    id: String,
    title: String,
    role: Role,
    /// The tokens of the turns that said what they used: all of them, then
    /// those in, out and cached.
    tokens: u64,
    input: u64,
    output: u64,
    cached: u64,
    /// How many turns said what they used, and how many did not.
    said: usize,
    unsaid: usize,
    /// The tokens in its context and the context's size, as it last said.
    context: Option<(u64, u64)>,
    plan: Option<Plan>,
}

/// A plan's limit as an agent reports it.
struct Plan {
    /// Which limit, in the agent's words.
    limit: String,
    /// How much of it is used, from 0 to 1.
    used: Option<f64>,
    /// When it resets, in seconds since 1970.
    resets: Option<u64>,
    /// When the agent said so, in seconds since 1970.
    heard: u64,
}

impl Plan {
    /// The limit in a few words, at `now` in seconds since 1970: how much
    /// of it is used, and how long until it resets.
    fn line(&self, now: u64) -> String {
        let mut line = String::new();
        if let Some(used) = self.used {
            line.push_str(&format!("{:.0}% of ", used * 100.0));
        }
        line.push_str(&format!("the {} limit", printable(&self.limit)));
        if let Some(left) = self.resets.and_then(|resets| resets.checked_sub(now)) {
            line.push_str(&format!(", resets in {}", span(left)));
        }
        line
    }
}

impl Use {
    /// The count among `all` of what the agent `id` used as `role`, begun
    /// if it has none.
    fn of<'a>(all: &'a mut Vec<Self>, id: &str, title: &str, role: Role) -> Option<&'a mut Self> {
        let its = |used: &Self| used.id == id && used.role == role;
        if !all.iter().any(its) {
            all.push(Self {
                id: id.to_owned(),
                title: title.to_owned(),
                role,
                ..Self::default()
            });
        }
        all.iter_mut().find(|used| its(used))
    }

    /// Keeps what a `usage_update` heard at `now` carries: how full the
    /// context is, and the plan's limit. ⚠ The protocol has no place for a
    /// plan's limit: Claude Code's adapter says, under a key of its own.
    fn heard(&mut self, update: &protocol::UsageUpdate, now: u64) {
        self.context = Some((update.used, update.size));
        let limit = update
            .meta
            .as_ref()
            .and_then(|meta| meta.get("_claude/rateLimit"));
        let Some((limit, name)) =
            limit.and_then(|limit| Some((limit, text(limit, "rateLimitType")?)))
        else {
            return;
        };
        let window = limit.get("unifiedWindows").and_then(|all| all.get(name));
        self.plan = Some(Plan {
            limit: name.replace('_', " "),
            used: window
                .and_then(|window| window.get("utilization"))
                .and_then(Value::as_f64),
            resets: window
                .and_then(|window| window.get("resetsAt"))
                .or(limit.get("resetsAt"))
                .and_then(Value::as_u64),
            heard: now,
        });
    }

    /// What it said it used in a few words, where it said anything: its
    /// tokens over its turns, or reviews, as `what` names them, and how full
    /// its context is.
    fn short(&self, what: &str) -> Option<String> {
        let mut parts = Vec::new();
        if self.said > 0 {
            let said = some(self.said, what);
            parts.push(format!("{} tokens in {said}", count(self.tokens)));
        }
        if self.unsaid > 0 {
            parts.push(format!("{} said nothing", some(self.unsaid, what)));
        }
        if let Some((filled, size)) = self.context {
            parts.push(format!("context {} of {}", count(filled), count(size)));
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// Counts a turn that ended saying `usage` of what it used, or nothing.
    /// Its tokens when it said: all of them, then those in, out and cached.
    fn count(&mut self, usage: Option<&protocol::Usage>) -> Option<[u64; 4]> {
        let said = usage.map(|usage| {
            let cached = usage.cached_read_tokens.unwrap_or(0);
            [
                usage.total_tokens,
                usage.input_tokens,
                usage.output_tokens,
                cached.saturating_add(usage.cached_write_tokens.unwrap_or(0)),
            ]
        });
        let Some([total, input, output, cached]) = said else {
            self.unsaid += 1;
            return None;
        };
        self.said += 1;
        self.tokens = self.tokens.saturating_add(total);
        self.input = self.input.saturating_add(input);
        self.output = self.output.saturating_add(output);
        self.cached = self.cached.saturating_add(cached);
        said
    }
}

/// The number `row` holds under `key`.
fn number_at(row: &Value, key: &str) -> Option<usize> {
    usize::try_from(row.get(key)?.as_u64()?).ok()
}

/// Now, in seconds since 1970.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// A count of tokens in a few characters: 999, 17.2k, 1.3M.
pub(crate) fn count(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..999_950 => {
            let tenths = (tokens + 50) / 100;
            format!("{}.{}k", tenths / 10, tenths % 10)
        }
        _ => {
            let tenths = tokens.saturating_add(50_000) / 100_000;
            format!("{}.{}M", tenths / 10, tenths % 10)
        }
    }
}

/// A length of time in its two largest units: 2d 3h, 3h 20m, 12m.
fn span(seconds: u64) -> String {
    let (days, hours, minutes) = (
        seconds / 86_400,
        seconds % 86_400 / 3_600,
        seconds % 3_600 / 60,
    );
    match (days, hours) {
        (0, 0) => format!("{minutes}m"),
        (0, _) => format!("{hours}h {minutes}m"),
        _ => format!("{days}d {hours}h"),
    }
}

/// Why an agent refused `method`. ⚠ A sign-in is the person's to do, in the
/// agent's own program: this CLI never starts one.
fn refused(method: &str, refusal: &RpcError) -> anyhow::Error {
    if refusal.wants_sign_in() {
        anyhow::anyhow!(
            "the agent is not signed in: sign in with the agent's own program, then start the chat again"
        )
    } else {
        anyhow::anyhow!(
            "the agent refused {method}: {}",
            printable(&refusal.message)
        )
    }
}

/// One prompt and what the agent does with it.
struct Turn {
    /// The slot of the agent it is with.
    slot: usize,
    /// The id of the `session/prompt` request that ends it.
    request: u64,
    task: String,
    /// Permission requests waiting for the person: the first is the one
    /// shown, when one of this turn's is.
    asks: VecDeque<Ask>,
    cancelling: bool,
    handoff: bool,
    /// What the agent has said in it.
    said: String,
    /// The files it has changed, as it said.
    files: Vec<String>,
}

impl Turn {
    fn new(slot: usize, request: u64, task: &str) -> Self {
        Self {
            slot,
            request,
            task: task.to_owned(),
            asks: VecDeque::new(),
            cancelling: false,
            handoff: false,
            said: String::new(),
            files: Vec::new(),
        }
    }

    /// Keeps what `update` adds to the turn's record: its text, and the
    /// files a change names.
    fn heard(&mut self, update: &protocol::SessionUpdate) {
        said_in(&mut self.said, update);
        for part in Called::of(update).map_or_default(|called| called.content) {
            if let protocol::ToolCallContent::Diff(diff) = part {
                let path = diff.path.to_string_lossy();
                if !self.files.iter().any(|file| *file == path) {
                    self.files.push(path.into_owned());
                }
            }
        }
    }

    /// Takes `line` as the answer to the request shown, or shows it again.
    /// ⚠ Never to one not yet shown: the chat shows the next that waits.
    fn answer(&mut self, agent: &mut Agent, screen: &mut Screen<'_, '_>, line: &str) -> Result<()> {
        let Some(ask) = self.asks.front() else {
            return Ok(());
        };
        let Some(option) = ask.answered(screen, line)? else {
            return Ok(());
        };
        agent.respond(&ask.id, acp::selected(option))?;
        self.asks.pop_front();
        Ok(())
    }

    fn refuse_all(&mut self, agent: &mut Agent) -> Result<()> {
        for ask in self.asks.drain(..) {
            agent.respond(&ask.id, acp::cancelled())?;
        }
        Ok(())
    }
}

/// An agent's request for permission, with the answers it offers.
struct Ask {
    id: Value,
    title: String,
    /// Each option's id, name and kind.
    options: Vec<(String, String, String)>,
    /// When it was shown to the person, once it has been.
    shown: Option<Instant>,
    /// Where it came among the requests the chat has taken in.
    order: usize,
}

impl Ask {
    /// The request `id` in `params`, named by the command it would run when
    /// that is known, from the request or from `called`, the tool call it is
    /// about as the chat has seen it; a title can be as bare as "Terminal".
    fn new(id: Value, request: &protocol::RequestPermissionRequest, called: Option<&Tool>) -> Self {
        let call = &request.tool_call.fields;
        let command = command(call.raw_input.as_ref())
            .or_else(|| called.and_then(|tool| tool.command.as_deref()));
        let named = call
            .title
            .as_deref()
            .or_else(|| called.map(|tool| tool.title.as_str()))
            .filter(|title| !title.is_empty());
        let title = match (command, named) {
            (Some(command), _) => format!("$ {command}"),
            (None, Some(title)) => title.to_owned(),
            (None, None) => "something it did not name".to_owned(),
        };
        let kind = |option: &protocol::PermissionOption| match option.kind {
            protocol::PermissionOptionKind::AllowOnce => "allow_once",
            protocol::PermissionOptionKind::AllowAlways => "allow_always",
            protocol::PermissionOptionKind::RejectOnce => "reject_once",
            protocol::PermissionOptionKind::RejectAlways => "reject_always",
            _ => "",
        };
        let options = request
            .options
            .iter()
            .map(|option| {
                let id = option.option_id.to_string();
                (id, option.name.clone(), kind(option).to_owned())
            })
            .collect();
        Self {
            id,
            title,
            options,
            shown: None,
            order: 0,
        }
    }

    /// The id of the option `line` picks, the request having been shown
    /// long enough to be read: else why it picks none is said.
    fn answered(&self, screen: &mut Screen<'_, '_>, line: &str) -> Result<Option<&str>> {
        if self
            .shown
            .is_none_or(|shown| shown.elapsed() < screen.settle)
        {
            screen.aside(TOO_SOON)?;
            return Ok(None);
        }
        let option = self.chosen(line);
        if option.is_none() {
            screen.aside("(answer with one of the numbers)")?;
        }
        Ok(option)
    }

    /// The id of the option `line` picks: its number, or `y`, `a` or `n` for
    /// the first that allows once, allows always or rejects.
    fn chosen(&self, line: &str) -> Option<&str> {
        let line = line.trim().to_ascii_lowercase();
        let by_kind = |kind: &str| self.options.iter().find(|option| option.2 == kind);
        let option = match line.as_str() {
            "y" | "yes" => by_kind("allow_once"),
            "a" | "always" => by_kind("allow_always"),
            "n" | "no" => by_kind("reject_once"),
            number => by_number(&self.options, number),
        };
        option.map(|option| option.0.as_str())
    }
}

/// A tool call as far as its updates have described it.
#[derive(Default)]
struct Tool {
    title: String,
    command: Option<String>,
    kind: protocol::ToolKind,
    shown: bool,
}

/// Keeps in `said` the text `update` adds to a turn.
fn said_in(said: &mut String, update: &protocol::SessionUpdate) {
    match update {
        protocol::SessionUpdate::AgentMessageChunk(chunk) => {
            if let protocol::ContentBlock::Text(chunk) = &chunk.content {
                said.push_str(&chunk.text);
            }
        }
        // Text either side of a tool is two things said.
        protocol::SessionUpdate::ToolCall(_) | protocol::SessionUpdate::ToolCallUpdate(_)
            if !said.is_empty() && !said.ends_with('\n') =>
        {
            said.push('\n');
        }
        _ => {}
    }
}

/// What an update says of a tool call, whichever of the protocol's two
/// updates carries it.
struct Called<'a> {
    id: &'a str,
    title: Option<&'a str>,
    kind: Option<protocol::ToolKind>,
    status: Option<protocol::ToolCallStatus>,
    content: &'a [protocol::ToolCallContent],
    input: Option<&'a Value>,
    output: Option<&'a Value>,
}

impl<'a> Called<'a> {
    fn of(update: &'a protocol::SessionUpdate) -> Option<Self> {
        match update {
            protocol::SessionUpdate::ToolCall(call) => Some(Self {
                id: &call.tool_call_id.0,
                title: Some(&call.title),
                kind: Some(call.kind),
                status: Some(call.status),
                content: &call.content,
                input: call.raw_input.as_ref(),
                output: call.raw_output.as_ref(),
            }),
            protocol::SessionUpdate::ToolCallUpdate(call) => Some(Self {
                id: &call.tool_call_id.0,
                title: call.fields.title.as_deref(),
                kind: call.fields.kind,
                status: call.fields.status,
                content: call.fields.content.as_deref().unwrap_or_default(),
                input: call.fields.raw_input.as_ref(),
                output: call.fields.raw_output.as_ref(),
            }),
            _ => None,
        }
    }
}

/// What a screen keeps between the updates it draws.
#[derive(Default)]
struct Drawing {
    /// Text has been written since the last newline.
    mid_line: bool,
    tools: HashMap<String, Tool>,
}

impl Drawing {
    /// The tool call a permission request in `params` is about, as far as
    /// its updates have described it.
    fn tool_called(&self, request: &protocol::RequestPermissionRequest) -> Option<&Tool> {
        self.tools.get(&*request.tool_call.tool_call_id.0)
    }
}

/// The most lines of what a tool printed that are drawn.
const OUTPUT_LIMIT: usize = 40;

/// What the person sees: text as it streams, and a line for everything else.
struct Screen<'a, 'b> {
    out: &'a mut dyn Write,
    /// Where a person at a terminal is told what to type.
    hint: Option<&'b mut dyn Write>,
    prompt: Option<&'b mut dyn FnMut(Option<Question>)>,
    names: Option<&'b mut dyn FnMut(Vec<Name>)>,
    board: Option<&'b mut dyn FnMut(Option<Vec<String>>)>,
    settle: Duration,
    colour: bool,
    drawing: Drawing,
}

impl<'a, 'b> Screen<'a, 'b> {
    fn confirmation(&mut self, shown: Instant, line: &str) -> Result<Option<bool>> {
        if shown.elapsed() < self.settle {
            self.aside(TOO_SOON)?;
            return Ok(None);
        }
        let Some(approved) = yes_or_no(line) else {
            self.aside(YES_OR_NO)?;
            return Ok(None);
        };
        // A command typed as soon as the outcome appears belongs to the message prompt.
        if let Some(prompt) = self.prompt.as_mut() {
            prompt(None);
        }
        Ok(Some(approved))
    }

    fn new(out: &'a mut dyn Write, terminal: Option<Terminal<'b>>) -> Self {
        let (hint, prompt, names, board, settle, colour) = match terminal {
            Some(terminal) => (
                Some(terminal.hint),
                terminal.prompt,
                terminal.names,
                terminal.board,
                terminal.settle,
                terminal.colour,
            ),
            None => (None, None, None, None, Duration::ZERO, false),
        };
        Self {
            out,
            hint,
            prompt,
            names,
            board,
            settle,
            colour,
            drawing: Drawing::default(),
        }
    }

    /// A screen nobody sits at, which draws onto `out` from where
    /// `drawing` left off: a run's turn is drawn so, to be shown whole
    /// once it ends.
    fn apart(out: &'a mut dyn Write, drawing: Drawing) -> Self {
        Self {
            drawing,
            ..Self::new(out, None)
        }
    }

    /// What it keeps for the next update it is to draw.
    fn drawing(self) -> Drawing {
        self.drawing
    }

    /// `text` for a person at a terminal, and for nobody else.
    fn hint(&mut self, text: &str) -> Result<()> {
        if let Some(hint) = self.hint.as_mut() {
            write!(hint, "{text}")?;
            hint.flush()?;
        }
        Ok(())
    }

    /// A line the person must see to answer: beside the chat when there is
    /// a terminal, since the chat itself may be going to a file.
    fn aside(&mut self, line: &str) -> Result<()> {
        if self.hint.is_none() {
            return self.note(line);
        }
        self.end_line()?;
        self.hint(&format!("{line}\n"))
    }

    /// The lines of a list the person asked for, each dimmed or not: beside
    /// the chat at a terminal, where one that takes colour dims them, else
    /// in the chat.
    fn listed(&mut self, lines: &[(String, bool)]) -> Result<()> {
        self.end_line()?;
        for (line, dim) in lines {
            match self.hint.as_mut() {
                Some(hint) if *dim && self.colour => writeln!(hint, "\u{1b}[2m{line}\u{1b}[22m")?,
                Some(hint) => writeln!(hint, "{line}")?,
                None => writeln!(self.out, "{line}")?,
            }
        }
        if let Some(hint) = self.hint.as_mut() {
            hint.flush()?;
        }
        self.out.flush()?;
        Ok(())
    }

    /// `text` shown to the person under `heading`, each line marked as
    /// quoted: what an agent would be sent.
    fn shown(&mut self, heading: &str, text: &str) -> Result<()> {
        let mut lines = vec![(heading.to_owned(), false)];
        check::quote(&mut lines, text);
        self.listed(&lines)
    }

    fn end_line(&mut self) -> Result<()> {
        if self.drawing.mid_line {
            writeln!(self.out)?;
            self.drawing.mid_line = false;
        }
        self.out.flush()?;
        Ok(())
    }

    fn note(&mut self, line: &str) -> Result<()> {
        self.end_line()?;
        writeln!(self.out, "{line}")?;
        self.out.flush()?;
        Ok(())
    }

    /// One `session/update`. A kind this chat does not draw is skipped.
    fn update(&mut self, update: &protocol::SessionUpdate) -> Result<()> {
        match update {
            protocol::SessionUpdate::AgentMessageChunk(chunk) => {
                if let protocol::ContentBlock::Text(chunk) = &chunk.content
                    && !chunk.text.is_empty()
                {
                    let shown = lines(&chunk.text);
                    write!(self.out, "{shown}")?;
                    self.drawing.mid_line = !shown.ends_with('\n');
                    self.out.flush()?;
                }
            }
            update => match Called::of(update) {
                Some(called) => self.tool(&called)?,
                None => debug!("an update this chat does not draw"),
            },
        }
        Ok(())
    }

    /// A tool call, drawn once what it is doing is known: a command as
    /// `$ command`, anything else by its title; then what it changed and
    /// what it printed, and whether it failed.
    fn tool(&mut self, called: &Called<'_>) -> Result<()> {
        let tool = self.drawing.tools.entry(called.id.to_owned()).or_default();
        if let Some(title) = called.title {
            title.clone_into(&mut tool.title);
        }
        if let Some(kind) = called.kind {
            tool.kind = kind;
        }
        if let Some(command) = command(called.input) {
            tool.command = Some(command.to_owned());
        }
        let failed = called.status == Some(protocol::ToolCallStatus::Failed);
        let done = failed || called.status == Some(protocol::ToolCallStatus::Completed);
        let heading = match (&tool.command, tool.kind) {
            (Some(command), _) => Some(format!("$ {}", printable(command))),
            // A command not yet named: wait for the update that names it.
            (None, protocol::ToolKind::Execute) if !done => None,
            (None, _) if tool.title.is_empty() && !done => None,
            (None, _) => Some(format!("· {}", printable(&tool.title))),
        };
        let mut drawn = Vec::new();
        if !tool.shown
            && let Some(heading) = heading
        {
            tool.shown = true;
            drawn.push(heading);
        }
        for part in called.content {
            if let protocol::ToolCallContent::Diff(change) = part {
                let path = change.path.to_string_lossy();
                drawn.extend(diff(&path, change.old_text.as_deref(), &change.new_text));
            }
        }
        if done {
            if let Some(printed) = called.output.and_then(Value::as_str) {
                let printed = lines(printed);
                drawn.extend(
                    printed
                        .lines()
                        .take(OUTPUT_LIMIT)
                        .map(|line| format!("  {line}")),
                );
                let more = printed.lines().count().saturating_sub(OUTPUT_LIMIT);
                if more > 0 {
                    drawn.push(format!("  ({more} more lines)"));
                }
            }
            if failed {
                drawn.push("  (failed)".to_owned());
            }
            self.drawing.tools.remove(called.id);
        }
        if !drawn.is_empty() {
            self.end_line()?;
            for line in drawn {
                writeln!(self.out, "{line}")?;
            }
            self.out.flush()?;
        }
        Ok(())
    }

    fn ask(&mut self, ask: &mut Ask) -> Result<()> {
        ask.shown = Some(Instant::now());
        let choices: Vec<String> = ask
            .options
            .iter()
            .enumerate()
            .map(|(index, option)| format!("{}) {}", index + 1, printable(&option.1)))
            .collect();
        self.aside(&format!(
            "? {}\n  {}",
            printable(&ask.title),
            choices.join("   ")
        ))
    }

    /// The end of a turn: the line closed, and why it ended when that is
    /// anything but the agent having finished.
    fn end_turn(&mut self, result: &Ended) -> Result<()> {
        self.drawing.tools.clear();
        match result {
            Ok(answer) => match answer.stop_reason {
                protocol::StopReason::EndTurn => self.end_line(),
                protocol::StopReason::Cancelled => self.note("(stopped)"),
                protocol::StopReason::MaxTokens => {
                    self.note("(stopped: the model reached its output limit)")
                }
                protocol::StopReason::MaxTurnRequests => {
                    self.note("(stopped: the agent reached its limit of steps)")
                }
                protocol::StopReason::Refusal => self.note("(the model refused)"),
                other => self.note(&format!("(stopped: {})", acp::stopped(other))),
            },
            Err(refusal) => self.note(&format!(
                "(the agent could not answer: {})",
                printable(&refusal.message)
            )),
        }
    }
}

/// The command a tool call's `input` says it runs, when it says.
fn command(input: Option<&Value>) -> Option<&str> {
    input
        .and_then(|input| text(input, "command"))
        .filter(|command| !command.is_empty())
}

/// `text` made printable a line at a time, its newlines and tabs kept.
pub(crate) fn lines(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            line.split('\t')
                .map(printable)
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The most lines a side of a change may have and still be compared line by
/// line: the comparison's table is the two counts multiplied.
const DIFF_LIMIT: usize = 400;

/// A file change as lines: its path, then what left and what came.
fn diff(path: &str, old: Option<&str>, new: &str) -> Vec<String> {
    let path = printable(path);
    let old: Vec<&str> = old.map_or_default(|old| old.lines().collect());
    let new: Vec<&str> = new.lines().collect();
    let mut drawn = vec![format!("± {path}")];
    if old.len() > DIFF_LIMIT || new.len() > DIFF_LIMIT {
        drawn.push(format!("  ({} lines became {})", old.len(), new.len()));
        return drawn;
    }
    // table[i][j]: the longest run of lines old[i..] and new[j..] share.
    let mut table = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            let shared = if old.get(i) == new.get(j) {
                cell(&table, i + 1, j + 1) + 1
            } else {
                cell(&table, i + 1, j).max(cell(&table, i, j + 1))
            };
            if let Some(slot) = table.get_mut(i).and_then(|row| row.get_mut(j)) {
                *slot = shared;
            }
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < new.len() {
        let (left, right) = (old.get(i), new.get(j));
        if left.is_some() && left == right {
            i += 1;
            j += 1;
        } else if let Some(right) = right
            && (left.is_none() || cell(&table, i, j + 1) > cell(&table, i + 1, j))
        {
            drawn.push(format!("  + {}", lines(right)));
            j += 1;
        } else if let Some(left) = left {
            drawn.push(format!("  - {}", lines(left)));
            i += 1;
        }
    }
    drawn
}

fn cell(table: &[Vec<usize>], i: usize, j: usize) -> usize {
    table
        .get(i)
        .and_then(|row| row.get(j))
        .copied()
        .unwrap_or(0)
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

    /// A change is drawn as the lines that left and came, in order, and one
    /// too long to compare as its two sizes.
    #[test]
    fn a_change_is_drawn_line_by_line() {
        let changed = diff(
            "src/a.rs",
            Some("one\ntwo\nthree\n"),
            "one\n2\nthree\nfour\n",
        );
        assert_eq!(changed, ["± src/a.rs", "  - two", "  + 2", "  + four"]);
        assert_eq!(diff("new.txt", None, "hi\n"), ["± new.txt", "  + hi"]);
        let long = "x\n".repeat(DIFF_LIMIT + 1);
        let big = diff("big", Some(&long), "");
        assert_eq!(big, ["± big", "  (401 lines became 0)"]);
    }

    /// A record that can no longer be written keeps why until it is told.
    #[test]
    fn a_record_that_cannot_be_written_says_why_once() {
        let (mut record, _) = Record::open(None, Path::new("/"));
        // Opened for reading, this very program refuses the write.
        let unwritable = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        record.file = Some(unwritable);
        record.write(json!({ "by": "developer" }));
        assert!(record.file.is_none());
        assert!(record.unwritten.take().is_some());
        record.write(json!({ "by": "developer" }));
        assert!(record.unwritten.is_none());
    }

    fn asking(request: Value) -> protocol::RequestPermissionRequest {
        serde_json::from_value(request).unwrap()
    }

    /// What an agent prints cannot move the cursor or hide text, and keeps
    /// its own lines.
    #[test]
    fn printed_text_keeps_lines_and_loses_escapes() {
        assert_eq!(lines("a\n\tb\u{1b}[2Jc\r\n"), "a\n\tb[2Jc\n");
    }

    /// A permission request is answered by number or by letter, and by
    /// nothing else.
    #[test]
    fn a_permission_answer_picks_an_option() {
        let ask = Ask::new(
            json!(7),
            &asking(json!({ "sessionId": "s1",
                "toolCall": { "toolCallId": "t1", "rawInput": { "command": "rm x" } }, "options": [
                { "optionId": "once", "name": "Allow", "kind": "allow_once" },
                { "optionId": "always", "name": "Always", "kind": "allow_always" },
                { "optionId": "no", "name": "Reject", "kind": "reject_once" },
            ]})),
            None,
        );
        assert_eq!(ask.title, "$ rm x");
        assert_eq!(ask.chosen(" 2 "), Some("always"));
        assert_eq!(ask.chosen("Y"), Some("once"));
        assert_eq!(ask.chosen("a"), Some("always"));
        assert_eq!(ask.chosen("no"), Some("no"));
        for other in ["", "0", "4", "maybe", "-1"] {
            assert_eq!(ask.chosen(other), None, "{other}");
        }
    }

    /// The conclusion of a long final turn survives the hand-over.
    #[test]
    fn a_long_last_answer_keeps_its_beginning_and_end() {
        let answer = |text| Entry::Agent {
            by: "Writer".into(),
            text,
            files: Vec::new(),
            review: false,
            beside: None,
        };
        let start = "初".repeat(4_000);
        let end = "終".repeat(4_000);
        assert_eq!(
            happened(&[&answer(format!("{start}{end}"))]),
            format!("- Writer answered, in full:\n{start}{end}\n")
        );
        assert_eq!(
            happened(&[&answer(format!("{start}x{end}"))]),
            format!("- Writer answered, beginning and end:\n{start}\n[…middle omitted]\n{end}\n")
        );
    }

    /// A hand-over lists the checkout's changes as Git's own short status.
    #[cfg(unix)]
    #[test]
    fn uncommitted_changes_are_listed_as_git_lists_them() {
        let made = std::process::Command::new("/usr/bin/mktemp")
            .args(["-d", "/tmp/telmoni-chat-test-XXXXXXXX"])
            .output()
            .unwrap();
        let dir = PathBuf::from(std::str::from_utf8(&made.stdout).unwrap().trim());
        assert!(uncommitted(&dir, &[]).is_none());
        let init = snapshots::sealed(snapshots::GIT, &dir)
            .args(["init", "--quiet"])
            .output();
        assert_eq!(uncommitted(&dir, &[]), Some(Vec::new()));
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        let listed = uncommitted(&dir, &[]);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(init.unwrap().status.success());
        assert_eq!(listed.unwrap(), ["?? a.txt"]);
    }
}
