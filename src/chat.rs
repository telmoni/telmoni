//! A conversation shared by coding agents in the terminal or an editor. Each agent keeps its
//! own session. When the working agent changes, the chat record supplies what it missed.

pub mod acp_editor;
mod asks;
pub mod board;
mod changes;
pub mod check;
pub mod evals;
mod handoff;
mod handover;
mod leaving;
mod ledger;
pub mod memories;
mod models;
mod names;
mod record;
pub mod reviews;
pub mod runs;
mod screen;
mod seats;
mod sending;
mod settings;
pub(crate) mod snapshots;
pub mod testing;
mod turn;
mod usage;

use asks::Ask;
pub(crate) use changes::some;
use handoff::Stage;
use handover::{cut, happened};
use leaving::{Leaving, quits};
use names::{Target, addressed, named, nickname};
pub(crate) use record::record_lines;
use record::{Entry, Record};
pub(crate) use screen::lines;
use screen::{Drawing, Screen, Tool, command, diff, said_in};
use seats::{Seat, Seen};
use sending::{Asked, Pending, Recipient};
use turn::Turn;
use usage::{Role, Use};
pub(crate) use usage::{count, now};

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde_json::Value;
use tracing::debug;

use crate::acp::{self, Agent, Answer, Incoming, RpcError, Said, SignIn, protocol, unanswered};
use crate::transport::{one_line, printable};

/// What a chat waits on: its agents, each by the slot it was started in,
/// and the person.
#[derive(Debug)]
pub enum Event {
    Agent(usize, Incoming),
    Editor(crate::acp_editor::Command),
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

/// What `/help` shows.
const HELP: &str = "Chat commands\n\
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
     Ctrl-D              Close input on an empty line; an active turn can finish";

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
            return chat.over(&mut screen);
        }
        // One permission request is shown at a time, the oldest first: those
        // made while the board shows wait in its list until the person goes
        // back to the chat.
        if chat.board.is_none() {
            chat.show_ask(&mut screen, turn.as_mut())?;
        }
        let question = chat.question(turn.as_ref());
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
        match chat.next_held(&mut screen, &mut turn, &mut prompted)? {
            Step::Again => continue,
            Step::Over => return chat.over(&mut screen),
            Step::Wait => {}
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
            event @ (Event::Line(_) | Event::Edited(..)) => {
                chat.typed(&mut screen, &mut turn, question, event)?;
            }
            Event::InputClosed => chat.input_ended(turn.as_mut())?,
            Event::Interrupt => match turn.as_mut() {
                Some(turn) if !turn.cancelling => {
                    chat.cancel(turn)?;
                    screen.note("(stopping this turn; interrupt again to end the chat)")?;
                }
                None if chat.stop_look() => {
                    screen.note("(stopping this check; interrupt again to end the chat)")?;
                }
                _ => {
                    return chat.over(&mut screen);
                }
            },
            Event::Agent(slot, said) => {
                if chat.agent_event(&mut screen, &mut turn, slot, said)? {
                    names_stand = true;
                }
            }
        }
    }
}

/// What the chat does once the lines it holds were looked at.
enum Step {
    /// A line was taken: the chat looks again before it waits.
    Again,
    /// Nothing more can come: the chat ends.
    Over,
    /// The chat waits for what happens next.
    Wait,
}

impl Chat<'_> {
    /// Takes the next line held, when nothing is to be settled first: a
    /// change of model or agent comes before anything else is sent, and
    /// what was typed before a run asked permission waits behind the answer.
    fn next_held(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: &mut Option<Turn>,
        prompted: &mut bool,
    ) -> Result<Step> {
        if turn.is_some()
            || self.changing.is_some()
            || self.review_approval.is_some()
            || !self.deferred_updates.is_empty()
            || self.run_asks()
        {
            return Ok(Step::Wait);
        }
        // A typed message never answers a question: it waits for the answer.
        let waits = self.pending.is_some()
            && !self.input_closed
            && self.held.front().is_some_and(|(_, typed)| *typed);
        // ⚠ A check holds what is typed, as a turn does, so that nothing
        // else sends its agents anything: only an answer it asks for is
        // taken.
        let checking = self.check.is_some() && self.pending.is_none();
        let next = if waits || checking {
            None
        } else {
            self.held.pop_front()
        };
        match next {
            Some((line, typed)) => {
                // Nobody is left to answer the question it waited behind.
                if typed && self.pending.is_some() {
                    return Ok(Step::Again);
                }
                // What an idle agent sent late may have left a line open.
                screen.end_line()?;
                if self.pending.is_none() && self.run_command(screen, None, &line)? {
                    return Ok(Step::Again);
                }
                *turn = self.take(screen, &line)?;
                return Ok(Step::Again);
            }
            None if self.input_closed && !self.beside_busy() => return Ok(Step::Over),
            None => {
                if !*prompted && screen.prompt.is_none() {
                    screen.hint(if self.pending.is_some() {
                        "yes or no? "
                    } else {
                        "> "
                    })?;
                }
                *prompted = true;
            }
        }
        Ok(Step::Wait)
    }

    /// Takes a line the person typed or edited: the answer to what is
    /// asked, a command, or a message.
    fn typed(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: &mut Option<Turn>,
        question: Option<Question>,
        event: Event,
    ) -> Result<()> {
        let typed = matches!(event, Event::Edited(..));
        match event {
            Event::Edited(_, source) if source != question.map(|(shown, _)| shown) => {}
            Event::Line(line) | Event::Edited(line, _)
                if (line.trim() == "/runs" || chat_command(&line, "stop").is_some())
                    && self.run_command(screen, turn.as_ref(), &line)? => {}
            Event::Line(line) | Event::Edited(line, _)
                if matches!(self.leaving, Some(Leaving::Asked(_))) =>
            {
                self.leave(screen, turn.as_mut(), &line)?;
            }
            // A person is not kept waiting behind a turn to leave.
            Event::Line(line) | Event::Edited(line, _)
                if self.leaving.is_none() && screen.hint.is_some() && quits(&line) =>
            {
                self.quit(screen, turn.is_some())?;
            }
            Event::Edited(line, Some(_)) if self.pending.is_some() => {
                *turn = self.take(screen, &line)?;
            }
            Event::Edited(line, Some(shown))
                if self
                    .review_approval
                    .as_ref()
                    .is_some_and(|a| a.shown == shown) =>
            {
                self.approve_review(screen, &line, turn.is_some())?;
            }
            Event::Line(line) | Event::Edited(line, _)
                if self.leaving.is_none()
                    && self.pending.is_none()
                    && self.review_approval.is_none()
                    && !self.asking(turn.as_ref())
                    && self.run_command(screen, turn.as_ref(), &line)? => {}
            Event::Line(_) if self.review_approval.is_some() && !self.asking(turn.as_ref()) => {}
            // ⚠ A line answers the one request that is shown, a run's as a
            // turn's: never one still waiting behind it.
            Event::Line(line) | Event::Edited(line, _)
                if self.pending.is_none() && self.run_asks() =>
            {
                self.answer_run(screen, &line)?;
            }
            Event::Line(line) | Event::Edited(line, _) => {
                self.line_typed(screen, turn.as_mut(), line, typed)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Ends the chat. ⚠ One read by a script fails if a turn was given up at
    /// its deadline: closing the input cannot make that a success.
    fn over(&self, screen: &mut Screen<'_, '_>) -> Result<()> {
        screen.end_line()?;
        if self.expired && screen.hint.is_none() {
            bail!("{}", RpcError::stalled().message);
        }
        Ok(())
    }

    /// The person's input has ended: nothing is asked of them any more.
    fn input_ended(&mut self, turn: Option<&mut Turn>) -> Result<()> {
        self.input_closed = true;
        // A terminal whose input has ended shows no board.
        self.board = None;
        self.review_approval.take();
        if let Some(turn) = turn {
            turn.refuse_all(self.agent(turn.slot)?)?;
        }
        self.refuse_runs();
        Ok(())
    }

    /// Takes what the agent at `slot` sent: whether the names a line can
    /// start with stand as told.
    fn agent_event(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: &mut Option<Turn>,
        slot: usize,
        said: Incoming,
    ) -> Result<bool> {
        // A queued insertion receipt can still settle the old handoff's journal.
        if !matches!(said, Incoming::Inserted(_))
            && !self.seat(slot).is_ok_and(|seat| !seat.stopped)
        {
            return Ok(false);
        }
        match said {
            Incoming::Update(update) => {
                return self.agent_said(screen, turn.as_mut(), slot, &update);
            }
            Incoming::IncompleteUsage(meta) => {
                if let Some(used) = self.used_by(slot) {
                    used.incomplete(meta.as_ref(), now());
                }
            }
            // An agent's word on its sign-in is asked for, never drawn.
            Incoming::SignIn(_) => {}
            Incoming::Revised(chunks) => {
                if let Some(turn) = turn.as_mut().filter(|turn| turn.slot == slot) {
                    turn.said = screen::revised_text(&chunks);
                    screen.revised(chunks)?;
                    return Ok(true);
                }
            }
            Incoming::Withdrawn(id) => {
                if let Some(turn) = turn.as_mut().filter(|turn| turn.slot == slot) {
                    let shown = turn
                        .asks
                        .iter()
                        .any(|ask| ask.id == id && ask.shown.is_some());
                    turn.asks.retain(|ask| ask.id != id);
                    if shown {
                        screen.aside("(the agent withdrew its permission request)")?;
                    }
                }
            }
            Incoming::Permission { id, request } => {
                self.permission_asked(screen, turn.as_mut(), slot, id, &request)?;
            }
            Incoming::Inserted(id) => {
                if self.inserted(turn.as_ref(), slot, id).is_err() {
                    screen.aside(
                        "(the agent accepted the handover, but its receipt could not be saved)",
                    )?;
                }
            }
            Incoming::Expired(id) => {
                if let Some(ended) = turn.take_if(|turn| turn.slot == slot && turn.request == id) {
                    self.gave_up(&ended);
                    self.turn_over(screen, ended, &Err(RpcError::stalled()), false)?;
                    self.expired = true;
                    if self.current == slot {
                        screen.note(
                            "(the worker stopped; your next message opens a fresh session)",
                        )?;
                    }
                }
            }
            Incoming::Response { id, result } => {
                if let Some(mut ended) =
                    turn.take_if(|turn| turn.slot == slot && turn.request == id)
                {
                    ended.not_inserted = matches!(result, Ok(Answer::NotInserted));
                    self.turn_over(screen, ended, &acp::turn(result), true)?;
                } else if let Some((_, _, wanted)) = self
                    .changing
                    .take_if(|(asked_of, asked, _)| *asked_of == slot && *asked == id)
                {
                    match wanted {
                        Wanted::Model(picked) => {
                            self.model_answered(screen, slot, &picked, &result)?;
                            if let Some(message) = self.after_change.take() {
                                *turn = self.send_on(screen, slot, &picked, &message)?;
                            }
                        }
                        Wanted::Mode(picked) => {
                            self.mode_answered(screen, slot, &picked, &result)?;
                        }
                    }
                }
            }
            Incoming::Closed => {
                screen.end_line()?;
                if slot == self.current {
                    let id = self.seat(slot)?.id.clone();
                    return Err(Stopped { id }.into());
                }
                self.lost(screen, slot)?;
            }
        }
        Ok(false)
    }

    /// What the person is asked now, if anything: leaving comes before a
    /// yes or no, that before an agent's request, and a review's last.
    fn question(&self, turn: Option<&Turn>) -> Option<Question> {
        self.leaving
            .and_then(|leaving| match leaving {
                Leaving::Asked(shown) => Some((shown, "wait or stop? ")),
                Leaving::Soon => None,
            })
            .or_else(|| self.pending.as_ref().map(|p| (p.shown, "yes or no? ")))
            .or_else(|| self.ask_shown(turn).map(|shown| (shown, "choice? ")))
            .or_else(|| {
                self.review_approval
                    .as_ref()
                    .map(|a| (a.shown, "yes or no? "))
            })
    }

    /// Takes a line that answers nothing else: an answer to the turn's
    /// request, or a message, held while a turn or a check is going.
    fn line_typed(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: Option<&mut Turn>,
        line: String,
        typed: bool,
    ) -> Result<()> {
        match turn {
            Some(turn) if !turn.asks.is_empty() => {
                let agent = self.agent(turn.slot)?;
                turn.answer(agent, screen, &line)?;
            }
            _ if self.leaving.is_some() => {
                if !line.trim().is_empty() {
                    screen.aside("(the chat is ending: nothing was sent)")?;
                }
            }
            Some(_) => {
                if !line.trim().is_empty() {
                    screen.hint(if self.check.is_some() {
                        HELD_BY_CHECK
                    } else {
                        "(held until this turn ends)\n"
                    })?;
                    self.held.push_back((line, typed));
                }
            }
            None if line.trim().is_empty() => {}
            None => {
                if self.check.is_some() && self.pending.is_none() {
                    screen.hint(HELD_BY_CHECK)?;
                }
                self.held.push_back((line, typed));
            }
        }
        Ok(())
    }

    /// Takes what the agent in `slot` said unasked, and says whether it was
    /// drawn: what an agent says of itself is kept, never drawn.
    fn agent_said(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: Option<&mut Turn>,
        slot: usize,
        update: &protocol::SessionUpdate,
    ) -> Result<bool> {
        match update {
            protocol::SessionUpdate::ConfigOptionUpdate(said) => {
                self.options_said(screen, slot, &said.config_options)?;
            }
            protocol::SessionUpdate::CurrentModeUpdate(said) => {
                let mode = said.current_mode_id.to_string();
                self.mode_said(screen, slot, Some(&mode))?;
            }
            protocol::SessionUpdate::AvailableCommandsUpdate(said) => {
                if let Ok(seat) = self.seat_mut(slot) {
                    seat.commands = said
                        .available_commands
                        .iter()
                        .map(|command| (command.name.clone(), command.description.clone()))
                        .collect();
                }
            }
            protocol::SessionUpdate::UsageUpdate(usage) => {
                if let Some(used) = self.used_by(slot) {
                    used.heard(usage, now());
                }
            }
            protocol::SessionUpdate::Plan(plan) => {
                if let Ok(seat) = self.seat_mut(slot) {
                    seat.plan = board::steps(plan);
                }
            }
            // What an agent not working now says has nobody to read it.
            _ if slot != self.current => {
                debug!(slot, "an update from an agent not working now");
            }
            update => {
                if let Some(turn) = turn.filter(|turn| turn.slot == slot) {
                    turn.heard(update);
                }
                screen.update(update)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Holds a permission request for the person, or refuses it where
    /// nobody can answer.
    fn permission_asked(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: Option<&mut Turn>,
        slot: usize,
        id: Value,
        request: &protocol::RequestPermissionRequest,
    ) -> Result<()> {
        match turn {
            Some(turn) if turn.slot == slot && !turn.cancelling && !self.input_closed => {
                let mut ask = Ask::new(id, request, screen.drawing.tool_called(request));
                if ask.options.is_empty() {
                    // Nothing the person could pick.
                    self.agent(slot)?.respond(&ask.id, acp::cancelled())?;
                    screen.note("(the agent asked permission and offered no answer: refused)")?;
                } else {
                    if let Some(waiting) = self.review_approval.take() {
                        screen.aside(&waiting.cancelled_for("the writer's"))?;
                    }
                    self.asked += 1;
                    ask.order = self.asked;
                    turn.asks.push_back(ask);
                }
            }
            // Nobody to ask: outside its turn, or one being stopped.
            _ => self.agent(slot)?.respond(&id, acp::cancelled())?,
        }
        Ok(())
    }

    fn gave_up(&mut self, turn: &Turn) {
        if turn.handoff {
            self.expired_handoff = self
                .record
                .sending()
                .map(|change| (turn.slot, turn.request, change));
        }
        self.stop_seat(turn.slot);
    }

    fn inserted(&mut self, turn: Option<&Turn>, slot: usize, id: u64) -> Result<()> {
        let current = turn.is_some_and(|t| t.slot == slot && t.request == id && t.handoff);
        let late = self.expired_handoff.is_some_and(|(from, request, change)| {
            from == slot && request == id && Some(change) == self.record.sending()
        });
        if current || late {
            self.record.mark(Stage::Inserted)?;
        }
        Ok(())
    }

    /// Ends a turn, answered or given up at its deadline: what it changed, what it used and
    /// what a check waits on are settled here.
    fn turn_over(
        &mut self,
        screen: &mut Screen<'_, '_>,
        mut ended: Turn,
        result: &Ended,
        replied: bool,
    ) -> Result<()> {
        let delivered = result.is_ok() && !ended.not_inserted;
        if ended.handoff && replied && self.record.finish_handoff(delivered).is_err() {
            screen
                .aside("(the agent answered, but its response could not be saved for recovery)")?;
        }
        // The agent ended the turn over what it had asked.
        if !self.seat(ended.slot)?.stopped {
            ended.refuse_all(self.agent(ended.slot)?)?;
        }
        screen.end_turn(result)?;
        let after = self.snapshot(screen)?;
        self.missed(screen)?;
        let changed = self.ended(&ended, result, after.as_deref());
        if let Some(line) = self.back_after(delivered) {
            screen.note(&line)?;
        }
        if let Some(line) = changed {
            screen.hint(&format!("{line}\n"))?;
        }
        if let Some(line) = self.turn_used(ended.slot, result, now()) {
            screen.hint(&format!("{line}\n"))?;
        }
        self.check_answered(screen, &ended, result, after.as_deref())?;
        self.discard_stopped();
        Ok(())
    }
}

/// A change asked of an agent, by the id of what was asked for.
enum Wanted {
    Model(String),
    Mode(String),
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
    /// Whether a turn was given up at its deadline.
    expired: bool,
    /// A late insertion receipt applies only to this slot, request and journal entry.
    expired_handoff: Option<(usize, u64, u64)>,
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
            expired: false,
            expired_handoff: None,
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
    /// The agent working now, signed with its model.
    fn working(&self) -> String {
        self.seat(self.current).map_or_default(Seat::signed)
    }

    /// `what` happened, the agent working now staying.
    fn still(&self, what: &str) -> String {
        format!("({what}; still {})", self.working())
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
                    } else if let Ok(other) = self.seat_mut(from)
                        && !other.stopped
                    {
                        other.agent.respond(&id, acp::cancelled())?;
                    }
                }
                Ok(Event::Agent(from, Incoming::Closed)) if from == slot => {
                    return Err(Gone.into());
                }
                Ok(
                    event @ (Event::Agent(
                        _,
                        Incoming::Update(_)
                        | Incoming::IncompleteUsage(_)
                        | Incoming::Inserted(_)
                        | Incoming::Closed,
                    )
                    | Event::Review(..)
                    | Event::Run(..)
                    | Event::Board(..)
                    | Event::Tested(..)),
                ) => self.deferred_updates.push_back(event),
                Ok(Event::EditorClosed) => {
                    self.deferred_updates.push_back(Event::EditorClosed);
                    bail!("the editor disconnected");
                }
                Ok(Event::Editor(command)) => acp_editor::busy(command),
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
        if line.trim() == "/retry" {
            return self.retry(screen);
        }
        if let Some(pick) = chat_command(line, "model") {
            if pick.is_empty() {
                self.list_models(screen)?;
                return Ok(None);
            }
            return self.pick_model(screen, pick);
        }
        if self.command(screen, line)? {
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

    /// Does what a line asks when it is one of the chat's own commands
    /// that starts no turn: whether it was one.
    fn command(&mut self, screen: &mut Screen<'_, '_>, line: &str) -> Result<bool> {
        if line.trim() == "/handoff" {
            self.show_handoff(screen)?;
            return Ok(true);
        }
        if let Some(rest) = chat_command(line, "check") {
            self.check_asked(screen, rest)?;
            return Ok(true);
        }
        if line.trim() == "/help" {
            screen.aside(HELP)?;
            return Ok(true);
        }
        if let Some(pick) = chat_command(line, "mode") {
            let Some(slot) = self.ready_seat(screen, self.current)? else {
                return Ok(true);
            };
            self.select(slot);
            if pick.is_empty() {
                self.list_modes(screen)?;
            } else {
                self.pick_mode(screen, pick)?;
            }
            return Ok(true);
        }
        if line.trim() == "/usage" {
            self.usage(screen, now())?;
            return Ok(true);
        }
        if let Some(rest) = chat_command(line, "changes") {
            self.changes(screen, rest)?;
            return Ok(true);
        }
        if line.trim() == "/undo" {
            self.undo(screen)?;
            return Ok(true);
        }
        if line.trim() == "/redo" {
            self.redo(screen)?;
            return Ok(true);
        }
        if let Some(rest) = chat_command(line, "keep") {
            self.keep(screen, rest)?;
            return Ok(true);
        }
        if let Some(rest) = chat_command(line, "discard") {
            self.discard(screen, rest)?;
            return Ok(true);
        }
        if let Some(rest) = chat_command(line, "brief") {
            self.brief(screen, rest)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Shows the last change of agent, and what it sent.
    fn show_handoff(&self, screen: &mut Screen<'_, '_>) -> Result<()> {
        match &self.record.change {
            Some(change) => {
                screen.aside(&change.summary())?;
                change.show_payload(screen)?;
            }
            None => screen.aside("(no handoff recorded in this chat)")?,
        }
        Ok(())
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
            let differs = !seat.on(model);
            if differs {
                if seat.models.is_none() {
                    screen.note("(the requested model is unavailable; nothing was sent)")?;
                    return Ok(None);
                }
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
            Some(seat) if seat.stopped => (&unseen, seat.title.clone(), false),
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

/// What an agent says of something, on one line of a length a list takes.
fn in_a_line(said: &str) -> String {
    one_line(said).chars().take(120).collect()
}

/// What follows the chat's command `/name` on `line`, when it gives it.
fn chat_command<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let rest = line.trim().strip_prefix('/')?.strip_prefix(name)?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// What is said of the runs `ids` the person chose not to discard.
fn not_discarded(ids: &[usize]) -> String {
    match ids {
        [one] => format!("(run #{one} was not discarded)"),
        _ => format!("(runs {} were not discarded)", evals::numbers(ids)),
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

/// The number `row` holds under `key`.
fn number_at(row: &Value, key: &str) -> Option<usize> {
    usize::try_from(row.get(key)?.as_u64()?).ok()
}
