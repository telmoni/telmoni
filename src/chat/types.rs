//! The terminal, editor and workers share one stream of events.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;

use super::{board, reviews, runs, testing};
use crate::acp::{Agent, Incoming, RpcError, Said, protocol};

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
