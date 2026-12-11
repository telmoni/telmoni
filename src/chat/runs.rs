//! Runs: an agent given a task of its own in a checkout of its own, beside
//! the chat, whose work the developer then keeps or discards. ⚠ Nothing a
//! run changes reaches the developer's folder until they say yes to it.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::acp::{self, Agent, Answer, Incoming, RpcError, called, models, protocol, text};
use crate::auth::storage::private_dir;
use crate::transport::{printable, printable_error};

use super::changes::{self, drawn, most, paths, shown, some};
use super::memories::Block;
use super::reviews::{Approval, asked, ended, failed, refuse};
use super::snapshots::{self, Change, GIT, How, Merged, RULES, Store};
use super::testing::{self, STOPPED, STOPPING, Tests};
use super::{
    Ask, Asked, Beside, Chat, Drawing, Entry, Event, Pending, Role, START_LIMIT, Screen, Target,
    Use, addressed, board, lines, now, settings,
};

/// The most runs at work at once.
pub(super) const AT_ONCE: usize = 3;

/// A run's checkout, in its own folder, and the folder beside it that
/// holds what is kept of it: its index and the ignore rules it began with.
const TREE: &str = "tree";
const OWN: &str = "own";

/// The checkout and the folder beside it in the folder `home`, a run's
/// own or a project's tests'.
fn made_in(home: &Path) -> (PathBuf, PathBuf) {
    (home.join(TREE), home.join(OWN))
}

/// Who a commit made in a run's checkout is by: no person.
const NAME: &str = "Telmoni run";
const EMAIL: &str = "run@telmoni.invalid";

/// How a run stands whose end the chat's record does not hold.
const INTERRUPTED: &str = "interrupted";

/// Why a run ends whose agent has gone.
const DISCONNECTED: &str = "its agent disconnected";

/// The most files a run's conflicts are shown in, and the most lines of each.
const CONFLICTS: usize = 10;
const MARKED: usize = 30;

/// What a run's agent can reach, as the person is told before one starts.
pub(super) const REACH: &str = "works in a copy of this repository of its own, with its whole history. \
    This folder's files are there as they are when it starts, uncommitted changes included, \
    or as they were before the turn going began; the rest of the repository is as the last \
    commit has it. .env-prefixed files and credentials.json are there only as a commit holds \
    them. It is not closed off: it runs as you run it, signed in as you are, and can reach what \
    you can. What it changes in that copy comes here only if you keep it.";

/// How Git is started to read a run's checkout, and where it then finds
/// the chat's store, the checkout and the run's own folder.
#[derive(Debug, Clone)]
pub struct View {
    /// The program, then its first arguments.
    pub start: Vec<OsString>,
    pub store: PathBuf,
    pub work: PathBuf,
    pub own: PathBuf,
}

/// What a run is started with.
#[derive(Debug, Clone)]
pub struct Start {
    /// Its number among what works beside the chat.
    pub id: usize,
    /// Its agent, by id, and the model the person named, by its id.
    pub agent: String,
    pub model: Option<String>,
    /// Its first message: the task, opened by the memories it is given.
    pub task: String,
    /// The snapshot of the chat's folder that its checkout begins as.
    pub base: String,
    /// The run's own folder, which its checkout is made in.
    pub home: PathBuf,
    /// The chat's store of snapshots.
    pub store: PathBuf,
    /// The developer's repository: the top of its working tree, the chat's
    /// folder from there, and the commit it is at, once it has one.
    pub top: PathBuf,
    pub within: PathBuf,
    pub head: Option<String>,
    /// The ignore rules the checkout is listed by, beyond its own files'.
    pub rules: Vec<u8>,
}

/// What a run says of itself.
#[derive(Debug)]
pub enum Update {
    /// Its agent has opened a session: its name, and its model's when it
    /// says.
    Working {
        title: String,
        model: Option<String>,
    },
    /// One update of its session, as its agent sent it.
    Heard(Box<protocol::SessionUpdate>),
    /// Its agent asks permission: the request's id, and what it asks.
    Asks(Value, Box<protocol::RequestPermissionRequest>),
    /// Its turn ended, with its agent's answer or refusal; and its files
    /// then, by their snapshot, or why none was taken.
    Ended {
        result: Result<protocol::PromptResponse, RpcError>,
        files: Result<String, String>,
    },
    /// Its agent is gone, and how the run stands for it; and its files as
    /// that left them, where its checkout had been made.
    Gone {
        state: String,
        files: Option<Result<String, String>>,
    },
}

/// What a run's thread is sent.
enum Mail {
    From(Incoming),
    /// A message for its agent, its turn having ended.
    Prompt(String),
    /// The person's answer to the permission request of that id.
    Answer(Value, protocol::RequestPermissionResponse),
    Stop,
}

/// Control of one run, independent of the chat's own session.
pub struct Worker {
    cancelled: Arc<AtomicBool>,
    inbox: Sender<Mail>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Makes the run's checkout and starts its agent there on its task.
    /// `launch` starts the agent in the checkout, in the folder of it that
    /// is the chat's, and says where the agent finds that folder; `view`
    /// says how Git is started to read the checkout from then on.
    pub fn start(
        start: Start,
        events: Sender<Event>,
        launch: impl FnOnce(
            &Path,
            &Path,
            &AtomicBool,
            Box<dyn Fn(Incoming) + Send + Sync>,
        ) -> Result<(Agent, PathBuf)>
        + Send
        + 'static,
        view: impl FnOnce(&Path, &Path, &Path) -> Result<View> + Send + 'static,
    ) -> Self {
        let (inbox, received) = mpsc::channel();
        let messages = inbox.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&cancelled);
        let thread = std::thread::spawn(move || {
            let id = start.id;
            let update = |what| events.send(Event::Run(id, what)).is_ok();
            let mut files = None;
            let sink: Box<dyn Fn(Incoming) + Send + Sync> = Box::new(move |message| {
                let _ = messages.send(Mail::From(message));
            });
            let worked = work(
                &start,
                (&received, &stopped),
                &update,
                &mut files,
                |tree, within| launch(tree, within, &stopped, sink),
                view,
            );
            let state = worked
                .unwrap_or_else(|why| failed(&format!("{why:#}"), stopped.load(Ordering::Acquire)));
            // Its agent has been stopped by now, and everything it started:
            // the checkout is as they left it.
            let files = files.map(|files: Store| recorded(&files));
            update(Update::Gone { state, files });
        });
        Self {
            cancelled,
            inbox,
            thread: Some(thread),
        }
    }

    /// Tells it to stop: its end follows as an update, like any other.
    fn stop(&self) {
        self.cancelled.store(true, Ordering::Release);
        let _ = self.inbox.send(Mail::Stop);
    }

    /// Sends its agent `message`, its turn having ended.
    fn prompt(&self, message: String) {
        let _ = self.inbox.send(Mail::Prompt(message));
    }

    /// Answers its agent's permission request `id` with `outcome`.
    fn answer(&self, id: Value, outcome: protocol::RequestPermissionResponse) {
        let _ = self.inbox.send(Mail::Answer(id, outcome));
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The snapshot of a run's files as they are now, or why none was taken.
fn recorded(files: &Store) -> Result<String, String> {
    let taken = files.take(&mut || ());
    taken.map_err(|why| printable_error(&why))
}

/// A run from its checkout's making to its agent's end: how it stands
/// then. `files` is given the store that reads its checkout, once made.
fn work(
    start: &Start,
    (received, stopped): (&Receiver<Mail>, &AtomicBool),
    update: &dyn Fn(Update) -> bool,
    files: &mut Option<Store>,
    launch: impl FnOnce(&Path, &Path) -> Result<(Agent, PathBuf)>,
    view: impl FnOnce(&Path, &Path, &Path) -> Result<View>,
) -> Result<String> {
    let stops = || stopped.load(Ordering::Acquire);
    let branch = format!("telmoni/run-{}", start.id);
    let origin = Origin {
        top: &start.top,
        head: start.head.as_deref(),
        rules: &start.rules,
        branch: &branch,
    };
    let chat = (start.store.as_path(), start.within.as_path());
    let (tree, store) = laid_out(&origin, &start.home, chat, &start.base, view)?;
    let files = files.insert(store);
    if stops() {
        return Ok(STOPPED.to_owned());
    }
    let (mut agent, folder) = launch(&tree, &start.within)?;
    if stops() {
        return Ok(STOPPED.to_owned());
    }
    let started = acp::started(request(&mut agent, received, acp::initialize())?)?;
    let opened = acp::opened(request(&mut agent, received, acp::new_session(&folder))?)?;
    let session = &opened.session_id.to_string();
    let title = called(&started);
    let offered = opened.config_options.as_deref().and_then(models);
    let model = on_model(
        &mut agent,
        received,
        session,
        offered,
        start.model.as_deref(),
    )?;
    if stops() || !update(Update::Working { title, model }) {
        return Ok(STOPPED.to_owned());
    }
    let mut message = start.task.clone();
    loop {
        let prompt = asked(
            &mut agent,
            acp::prompt(session, [message.as_str()]),
            DISCONNECTED,
        )?;
        let result = loop {
            match received.recv() {
                Ok(Mail::From(Incoming::Response { id, result })) if id == prompt => {
                    break acp::turn(result);
                }
                Ok(Mail::From(Incoming::Update(heard))) => {
                    if !update(Update::Heard(heard)) {
                        return Ok(STOPPED.to_owned());
                    }
                }
                Ok(Mail::From(Incoming::Permission { id, request })) => {
                    if !update(Update::Asks(id, request)) {
                        return Ok(STOPPED.to_owned());
                    }
                }
                Ok(Mail::From(Incoming::Closed)) => bail!(DISCONNECTED),
                Ok(Mail::Answer(id, outcome)) => agent.respond(&id, outcome)?,
                Ok(Mail::From(_) | Mail::Prompt(_)) => {}
                Ok(Mail::Stop) | Err(_) => return Ok(STOPPED.to_owned()),
            }
        };
        let taken = recorded(files);
        if !update(Update::Ended {
            result,
            files: taken,
        }) {
            return Ok(STOPPED.to_owned());
        }
        // Its turn over, it waits to be sent back, or for its end.
        message = loop {
            match received.recv() {
                Ok(Mail::Prompt(message)) => break message,
                Ok(Mail::From(Incoming::Closed)) => return Ok("ended".to_owned()),
                Ok(Mail::From(other)) => refuse(&mut agent, other, DISCONNECTED)?,
                Ok(Mail::Answer(..)) => {}
                Ok(Mail::Stop) | Err(_) => return Ok(STOPPED.to_owned()),
            }
        };
    }
}

/// What a checkout is made from: the developer's repository and the commit
/// it is at, the ignore rules it is listed by, and the branch it is on.
pub(super) struct Origin<'a> {
    pub(super) top: &'a Path,
    pub(super) head: Option<&'a str>,
    pub(super) rules: &'a [u8],
    pub(super) branch: &'a str,
}

/// A checkout of `origin` made in the folder `home`, the snapshot `snapshot`
/// of the chat's `store` laid out in it as `view` sees it: the checkout, and
/// its store.
pub(super) fn laid_out(
    origin: &Origin<'_>,
    home: &Path,
    (store, within): (&Path, &Path),
    snapshot: &str,
    view: impl FnOnce(&Path, &Path, &Path) -> Result<View>,
) -> Result<(PathBuf, Store)> {
    let (tree, own) = made_in(home);
    checkout(origin, &tree, &own)?;
    let view = view(&tree, store, &own)?;
    let apart = Store::apart(store, &tree, within, &own, view)?;
    apart.lay_out(snapshot)?;
    Ok((tree, apart))
}

/// Makes a checkout's own folder, a run's or a project's tests': a clone
/// of the developer's repository at the commit it is at, on a branch of
/// its own, and beside it the ignore rules it is listed by. ⚠ The
/// repository is copied whole and only read: no file of the copy is one of
/// its own, and nothing it or the person's settings name is started.
fn checkout(origin: &Origin<'_>, tree: &Path, own: &Path) -> Result<()> {
    private_dir(own)?;
    if tree.symlink_metadata().is_ok() {
        bail!("its checkout is already there");
    }
    let git = |cwd: &Path| {
        let mut git = snapshots::sealed(GIT, cwd);
        git.env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["-c", "core.hooksPath=/dev/null"]);
        git
    };
    let copied = snapshots::run(
        git(own)
            .args(["clone", "--quiet", "--no-local", "--no-checkout"])
            .args(["--template=", "--"])
            .arg(origin.top)
            .arg(tree),
        None,
    );
    copied.context("copying the repository")?;
    let branch = origin.branch;
    let at = match origin.head {
        Some(head) => vec!["checkout", "--quiet", "-B", branch, head],
        // No commit yet: the branch is named, and holds nothing.
        None => vec!["checkout", "--quiet", "-b", branch],
    };
    snapshots::run(git(tree).args(at), None).context("checking the copy out")?;
    for (key, value) in [("user.name", NAME), ("user.email", EMAIL)] {
        snapshots::run(git(tree).args(["config", key, value]), None)?;
    }
    // The copy has no way back to the repository it was made from.
    let _ = snapshots::run(
        git(tree).args(["config", "--unset", "remote.origin.url"]),
        None,
    );
    std::fs::write(own.join(RULES), origin.rules)?;
    Ok(())
}

/// Puts the run's session on the model the person named, and returns the
/// name of the model it is on, when its agent says. ⚠ A run never works on
/// another model than the one named: where its agent is not on it, and
/// cannot be put on it, the run does not start.
fn on_model(
    agent: &mut Agent,
    received: &Receiver<Mail>,
    session: &str,
    offered: Option<(String, acp::Offer)>,
    wanted: Option<&str>,
) -> Result<Option<String>> {
    let Some(wanted) = wanted else {
        return Ok(offered.map(|(_, offer)| printable(offer.current_name())));
    };
    let Some((option, mut offer)) = offered else {
        bail!("its agent offers no choice of model");
    };
    if !offer.choices.iter().any(|choice| choice.id == wanted) {
        bail!("its agent offers no model `{}`", printable(wanted));
    }
    if offer.current != wanted {
        let answer = request(agent, received, acp::set_option(session, &option, wanted))?;
        let said = match &answer {
            Answer::Options(options) => models(options),
            _ => None,
        };
        match said {
            Some((_, now)) => offer = now,
            // It agreed and said no more: the model is the one asked for.
            None => wanted.clone_into(&mut offer.current),
        }
        if offer.current != wanted {
            bail!(
                "its agent kept the model {}",
                printable(offer.current_name())
            );
        }
    }
    Ok(Some(printable(offer.name(wanted))))
}

/// Sends the run's agent a request made as it starts, and waits for its
/// answer.
fn request(
    agent: &mut Agent,
    received: &Receiver<Mail>,
    asking: protocol::ClientRequest,
) -> Result<Answer> {
    let method = asking.method().to_owned();
    let id = asked(agent, asking, DISCONNECTED)?;
    let until = Instant::now() + START_LIMIT;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match received.recv_timeout(left) {
            Ok(Mail::From(Incoming::Response { id: got, result })) if got == id => {
                return result.map_err(|refusal| {
                    if refusal.wants_sign_in() {
                        anyhow::anyhow!(
                            "its agent is not signed in: sign in to it with its own program"
                        )
                    } else {
                        anyhow::anyhow!(
                            "its agent refused {method}: {}",
                            printable(&refusal.message)
                        )
                    }
                });
            }
            Ok(Mail::From(other)) => refuse(agent, other, DISCONNECTED)?,
            Ok(Mail::Answer(..) | Mail::Prompt(_)) => {}
            Ok(Mail::Stop) | Err(RecvTimeoutError::Disconnected) => bail!(STOPPED),
            Err(RecvTimeoutError::Timeout) => bail!("its agent did not finish starting"),
        }
    }
}

/// A run the person asked for, until they say yes to it.
pub(super) struct Wanted {
    /// Its agent's id and name, and the model named, by its id.
    agent: String,
    name: String,
    model: Option<String>,
    task: String,
    /// The project's test command, as its settings named it when the run
    /// was shown for a yes.
    test: Option<String>,
    /// The memories its session opens with, as shown for a yes.
    memories: Option<Block>,
}

impl Wanted {
    /// A run by the agent or model `target` on `task`, its files tested
    /// with `test` where that names a command, its session opening with
    /// `memories`.
    pub(super) fn of(
        target: Target,
        task: String,
        test: Option<String>,
        memories: Option<Block>,
    ) -> Self {
        Self {
            agent: target.id,
            name: target.name,
            model: target.model,
            task,
            test,
            memories,
        }
    }

    /// Its agent and the model named, as a record says them.
    pub(super) fn row(&self) -> Value {
        json!({ "agent": self.agent, "model": self.model })
    }
}

/// A run's work to put in the developer's files, as they were shown it.
pub(super) struct Keeping {
    run: usize,
    /// The snapshot that holds their files with the run's work merged in.
    merged: String,
    /// The snapshot they were shown it against.
    shown: String,
    paths: Vec<PathBuf>,
}

/// A run as the chat keeps it.
pub(super) struct Run {
    worker: Option<Worker>,
    /// Its agent's id; and its name, with its model's, once it has said.
    agent: String,
    signed: Option<String>,
    task: String,
    /// The snapshot its checkout began as.
    base: String,
    state: String,
    /// Whether its agent is at work: starting, or in a turn.
    busy: bool,
    /// What its agent has said in the turn going.
    said: String,
    /// That turn as a screen draws one, kept aside until it ends, and what
    /// drawing it goes on from.
    drawn: Vec<u8>,
    drawing: Drawing,
    /// The snapshot of its files when they were last recorded.
    result: Option<String>,
    kept: bool,
    discarded: bool,
    /// What it was sent back to work with, in order.
    sent: Vec<String>,
    /// Its plan, as its agent last reported it.
    plan: Vec<board::Step>,
    /// The files it changed in its copy, in a line, as its last turn ended.
    files: Option<String>,
    /// What it said it used, counted for this run alone.
    spent: Use,
    /// The evaluation it is one of, by its number among this folder's.
    eval: Option<usize>,
    /// The project's test command its files are tested with as each of its
    /// turns ends, as the person was shown it.
    test: Option<String>,
    /// How the tests went, and on which snapshot of its files; and the
    /// tests at work.
    tests: Option<(String, Result<Tests, String>)>,
    testing: Option<testing::Worker>,
    /// How long its agent has worked over its turns, and since when in the
    /// turn going.
    worked: Duration,
    began: Option<Instant>,
    /// How many permission requests it brought to the person.
    requests: usize,
}

/// What an evaluation compares of one of its runs.
pub(super) struct Measures {
    /// Its agent, by its name and model once it has said them, and how it
    /// stands, its tests aside.
    pub(super) by: String,
    pub(super) state: String,
    /// Whether its agent is at work, and whether its tests are.
    pub(super) busy: bool,
    pub(super) testing: bool,
    /// The snapshot its files began as, and the one they were last
    /// recorded as.
    pub(super) base: String,
    pub(super) result: Option<String>,
    /// How its tests went on those last files, where they have.
    pub(super) tests: Option<Result<Tests, String>>,
    pub(super) worked: Duration,
    /// What it said it used, in a few words and in tokens, where it said.
    pub(super) used: Option<String>,
    pub(super) tokens: Option<u64>,
    pub(super) requests: usize,
    pub(super) kept: bool,
    pub(super) discarded: bool,
}

/// How tests that ended are written in a chat's record.
pub(super) fn tests_row(tests: &Result<Tests, String>) -> Value {
    match tests {
        Ok(tests) => json!({ "passed": tests.passed, "ended": tests.ended,
            "took": tests.took.as_secs() }),
        Err(why) => json!({ "not": why }),
    }
}

/// How tests ended as a record's `row` says, where it says.
pub(super) fn tests_read(row: &Value) -> Option<Result<Tests, String>> {
    if let Some(why) = text(row, "not") {
        return Some(Err(printable(why)));
    }
    Some(Ok(Tests {
        passed: row.get("passed").and_then(Value::as_bool),
        ended: printable(text(row, "ended")?),
        last: Vec::new(),
        took: Duration::from_secs(row.get("took").and_then(Value::as_u64).unwrap_or(0)),
    }))
}

/// A run by `agent` on `task`, from the snapshot `base`, standing as
/// `state` says, with no agent yet.
fn fresh(agent: String, task: String, base: String, state: &str) -> Run {
    Run {
        worker: None,
        agent,
        signed: None,
        task,
        base,
        state: state.to_owned(),
        busy: false,
        said: String::new(),
        drawn: Vec::new(),
        drawing: Drawing::default(),
        result: None,
        kept: false,
        discarded: false,
        sent: Vec::new(),
        plan: Vec::new(),
        files: None,
        spent: Use::default(),
        eval: None,
        test: None,
        tests: None,
        testing: None,
        worked: Duration::ZERO,
        began: None,
        requests: 0,
    }
}

impl Run {
    /// Takes in a line of a reopened chat's record: what it says of a run
    /// is kept among `all`, which each run and review has a number in.
    pub(super) fn heed(all: &mut Vec<Beside>, row: &Value) {
        let number = |key: &str| super::number_at(row, key)?.checked_sub(1);
        if let Some(index) = number("run") {
            if index == all.len()
                && let (Some(agent), Some(task), Some(base)) = (
                    text(row, "runAgent"),
                    text(row, "runTask"),
                    text(row, "runBase"),
                )
            {
                let (agent, task) = (printable(agent), lines(task));
                all.push(Beside::Run(Box::new(fresh(
                    agent,
                    task,
                    base.to_owned(),
                    INTERRUPTED,
                ))));
            }
            let Some(Beside::Run(run)) = all.get_mut(index) else {
                return;
            };
            if let Some(signed) = text(row, "runSigned") {
                run.signed = Some(printable(signed));
            }
            // Sent back, it is at work again until the record says it ended.
            if let Some(sent) = text(row, "runSent") {
                run.sent.push(lines(sent));
                run.state = INTERRUPTED.to_owned();
            }
            if let Some(state) = text(row, "runEnd") {
                run.state = printable(state);
            }
            if let Some(result) = text(row, "runResult") {
                run.result = Some(result.to_owned());
            }
            if let Some(eval) = super::number_at(row, "runEval") {
                run.eval = Some(eval);
            }
            if let Some(test) = text(row, "runTest") {
                run.test = Some(test.to_owned());
            }
            if let (Some(tested), Some(tests)) = (
                text(row, "runTested"),
                row.get("runTests").and_then(tests_read),
            ) {
                run.tests = Some((tested.to_owned(), tests));
            }
            if let Some(worked) = row.get("runWorked").and_then(Value::as_u64) {
                run.worked = Duration::from_secs(worked);
            }
            if let Some(requests) = row.get("runRequests").and_then(Value::as_u64) {
                run.requests = usize::try_from(requests).unwrap_or(usize::MAX);
            }
            if let Some(used) = row.get("runUsed") {
                let count = |key| used.get(key).and_then(Value::as_u64).unwrap_or(0);
                run.spent.said = usize::try_from(count("said")).unwrap_or(usize::MAX);
                run.spent.unsaid = usize::try_from(count("unsaid")).unwrap_or(usize::MAX);
                run.spent.tokens = count("tokens");
            }
        } else if let Some(Beside::Run(run)) = number("keep").and_then(|index| all.get_mut(index)) {
            run.kept = true;
        } else if let Some(Beside::Run(run)) =
            number("discard").and_then(|index| all.get_mut(index))
        {
            run.discarded = true;
        }
    }

    /// Whether its agent is at work, or its tests are: the chat does not
    /// end under either unasked.
    pub(super) fn busy(&self) -> bool {
        self.busy || self.testing.is_some()
    }

    /// The evaluation it is one of, by its number, where it is one's.
    pub(super) fn eval(&self) -> Option<usize> {
        self.eval
    }

    /// Whether its copy was deleted.
    pub(super) fn gone(&self) -> bool {
        self.discarded
    }

    /// Whether what it changed was kept in the files here.
    pub(super) fn kept(&self) -> bool {
        self.kept
    }

    /// What an evaluation compares of it.
    pub(super) fn measures(&self) -> Measures {
        let tests = self.last_tests().cloned();
        let tokens = (self.spent.said > 0).then_some(self.spent.tokens);
        Measures {
            by: self.by().to_owned(),
            state: self.state.clone(),
            busy: self.busy,
            testing: self.testing.is_some(),
            base: self.base.clone(),
            result: self.result.clone(),
            tests,
            worked: self.worked,
            used: self.spent.short("turn"),
            tokens,
            requests: self.requests,
            kept: self.kept,
            discarded: self.discarded,
        }
    }

    /// The tests run on its last files, if any were.
    fn last_tests(&self) -> Option<&Result<Tests, String>> {
        match &self.tests {
            Some((of, tests)) if self.result.as_ref() == Some(of) => Some(tests),
            _ => None,
        }
    }

    /// How its tests stand on its last files, as a list says it after how
    /// it stands: nothing while its agent works, or where none ran.
    fn tested(&self) -> &'static str {
        if self.busy {
            return "";
        }
        if self.testing.is_some() {
            return ", testing";
        }
        match self.last_tests() {
            Some(Ok(Tests {
                passed: Some(true), ..
            })) => ", tests passed",
            Some(Ok(Tests {
                passed: Some(false),
                ..
            })) => ", tests failed",
            Some(Ok(_)) => ", tests did not finish",
            Some(Err(_)) => ", tests not run",
            None => "",
        }
    }

    /// How the board lists it, as number `id`, waiting on the person for
    /// the permission `asks` where it does.
    pub(super) fn row(&self, id: usize, asks: Option<&str>) -> board::Row {
        board::Row {
            who: format!("#{id} · run · {}", self.by()),
            state: match asks {
                Some(_) => "needs permission".to_owned(),
                None => self.standing(),
            },
            task: board::first_line(&self.task),
            // The row names the run: what it waits for is the request's own.
            waits: asks.map(|title| {
                let own = title.strip_prefix(&asking(id, self.by()));
                own.unwrap_or(title).to_owned()
            }),
            plan: self.plan.clone(),
            files: self.files.clone(),
            used: self.spent.short("turn"),
            turns: Vec::new(),
        }
    }

    /// What it was asked: its task, then each message it was sent back with.
    pub(super) fn asked(&self) -> Vec<String> {
        let mut asked = vec![self.task.clone()];
        asked.extend(self.sent.iter().cloned());
        asked
    }

    /// Its turn going, as drawn so far.
    pub(super) fn going(&self) -> Option<String> {
        (self.busy && !self.drawn.is_empty())
            .then(|| String::from_utf8_lossy(&self.drawn).into_owned())
    }

    /// Its agent, by its name and model once it has said them.
    pub(super) fn by(&self) -> &str {
        self.signed.as_deref().unwrap_or(&self.agent)
    }

    /// How it stands, as a list says it.
    fn standing(&self) -> String {
        match (self.discarded, self.kept) {
            (true, _) => "discarded".to_owned(),
            (false, true) => format!("{}{}, kept", self.state, self.tested()),
            (false, false) => format!("{}{}", self.state, self.tested()),
        }
    }

    /// The line a list has for it: `asks` says whether it waits on the
    /// person for a permission.
    pub(super) fn listed(&self, id: usize, asks: bool) -> String {
        let standing = if asks {
            "needs permission".to_owned()
        } else {
            self.standing()
        };
        format!(
            "#{id} · run · {} · {standing}  {}",
            self.by(),
            printable(&self.task)
        )
    }

    /// Tells its agent to stop, when it has one, and its tests: whether
    /// either was there.
    pub(super) fn stop(&mut self) -> bool {
        let testing = self.testing.as_ref().inspect(|tests| tests.stop());
        let Some(worker) = &self.worker else {
            return testing.is_some();
        };
        if self.busy {
            self.state = STOPPING.to_owned();
        }
        worker.stop();
        true
    }

    /// Keeps what `update` adds to the turn going: what its agent says,
    /// and all of it as a screen draws a turn.
    fn heard(&mut self, update: &protocol::SessionUpdate) {
        super::said_in(&mut self.said, update);
        if let protocol::SessionUpdate::Plan(plan) = update {
            self.plan = board::steps(plan);
        }
        let mut screen = Screen::apart(&mut self.drawn, std::mem::take(&mut self.drawing));
        // Drawn in memory: nothing there fails.
        let _ = screen.update(update);
        self.drawing = screen.drawing();
    }
}

/// What names a permission request of run `id`'s, its agent `by`, before
/// the request's own title: the writer's and each run's are shown as one.
fn asking(id: usize, by: &str) -> String {
    format!("run #{id} · {by}: ")
}

/// What a run changed in its copy, in a line for the board, where that is
/// known.
fn named(changed: &Result<Option<Vec<Change>>, String>) -> Option<String> {
    match changed {
        Ok(Some(changes)) if changes.is_empty() => Some("none in its copy".to_owned()),
        Ok(Some(changes)) => Some(changes::named(changes, &BTreeSet::new())),
        _ => None,
    }
}

/// The run numbered `id` among `all`, when that number is a run's.
fn among(all: &mut [Beside], id: usize) -> Option<&mut Run> {
    match super::nth_mut(all, id) {
        Some(Beside::Run(run)) => Some(&mut **run),
        _ => None,
    }
}

/// The run or review a line names by `number`, with or without its `#`.
pub(super) fn numbered(number: &str) -> Option<usize> {
    let number = number.trim().trim_start_matches('#');
    number.parse::<usize>().ok().filter(|id| *id > 0)
}

/// What no run by a number is told.
const NO_SUCH_RUN: &str = "(no run with that number; /runs lists them)";

/// What is said when as many runs are at work as may be.
const FULL: &str =
    "(three runs are at work already: /runs lists them, and /stop <number> stops one)";

/// What a run is told that cannot be started for want of a recorded chat.
const UNRECORDED: &str = "(a run needs a recorded chat, to keep its copy beside)";

/// Where a run's checkout is made from: the chat's store of snapshots, the
/// developer's repository, the chat's folder in it and the commit it is
/// at, and the ignore rules its files are listed by.
pub(super) struct Placed {
    pub(super) store: PathBuf,
    pub(super) top: PathBuf,
    pub(super) within: PathBuf,
    pub(super) head: Option<String>,
    pub(super) rules: Vec<u8>,
}

impl Chat<'_> {
    /// The name the agent `agent` gives its model `model`, as far as the
    /// chat knows; else the model's id.
    fn model_name(&self, agent: &str, model: &str) -> String {
        let seats = self.seats.iter().filter(|seat| seat.id == agent);
        let offers = seats.filter_map(|seat| Some(&seat.models.as_ref()?.1));
        let others = self.looked.iter().flatten();
        let others = others.filter(|other| other.id == agent);
        let offers =
            offers.chain(others.filter_map(|other| other.said.as_ref().ok()?.models.as_ref()));
        let named = offers.map(|offer| offer.name(model)).next();
        printable(named.unwrap_or(model))
    }

    pub(super) fn a_run(&self, id: usize) -> Option<&Run> {
        match super::nth(&self.runs, id) {
            Some(Beside::Run(run)) => Some(&**run),
            _ => None,
        }
    }

    /// How many runs are at work.
    pub(super) fn at_work(&self) -> usize {
        let busy = |one: &&Beside| matches!(one, Beside::Run(run) if run.busy);
        self.runs.iter().filter(busy).count()
    }

    /// Takes what follows `/run`: a new run by the agent or model named,
    /// shown first for a yes, or a message for a run whose turn has ended.
    pub(super) fn run_asked(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        let named = format!("/{rest}");
        let Some((name, task)) = addressed(&named).filter(|(_, task)| !task.is_empty()) else {
            return screen.aside(
                "Usage: /run <agent or model> = <task>, or /run <number> = <message> to send \
                 that run back",
            );
        };
        if let Some(id) = numbered(name) {
            return self.send_back(screen, id, task);
        }
        let Some(target) = self.resolve(screen, name)? else {
            return Ok(());
        };
        if let Some(why) = self.unapproved(screen, "a run") {
            return screen.aside(&why);
        }
        if self.place.runs.is_none() {
            return screen.aside(UNRECORDED);
        }
        // Said before the person is asked: a run copies a Git working tree.
        if let Err(why) = self.opened() {
            let why = printable_error(&why);
            return screen.aside(&format!("(no run can start here: {why})"));
        }
        if self.at_work() >= AT_ONCE {
            return screen.aside(FULL);
        }
        let by = self.signed_as(&target);
        let task = lines(task.trim());
        let (test, tests) = self.tests_named("its files after each of its turns");
        screen.shown(
            &format!("Run by {by}\nA run {REACH} No chat history is sent.\nTask:"),
            &task,
        )?;
        if let Some(tests) = tests {
            screen.aside(&tests)?;
        }
        let memories = self.opening_shown(screen, &by)?;
        screen.aside("Start this run?")?;
        let wanted = Wanted::of(target, task.clone(), test, memories);
        self.review_approval = Some(Approval::run(by, task, wanted));
        Ok(())
    }

    /// The agent or model `target` as a run is signed before it says its
    /// own name: its agent's name, and its model's where one was named.
    pub(super) fn signed_as(&self, target: &Target) -> String {
        match &target.model {
            Some(model) => format!("{} · {}", target.name, self.model_name(&target.id, model)),
            None => target.name.clone(),
        }
    }

    /// The test command this folder's project settings name, and what the
    /// person is told of it before they say yes to what tests `what` with
    /// it: none where the settings name no command; where they cannot be
    /// read, why, and no command.
    pub(super) fn tests_named(&self, what: &str) -> (Option<String>, Option<String>) {
        match settings::read(self.place.cwd) {
            Ok(settings::Settings { test: Some(test) }) => {
                let told = format!(
                    "Tests: `{}`, as {} names them, run on {what}, each time in a checkout of \
                     their own, for at most {}",
                    printable(&test),
                    settings::FILE,
                    super::evals::spent(testing::LIMIT)
                );
                (Some(test), Some(told))
            }
            Ok(settings::Settings { test: None }) => (None, None),
            Err(why) => {
                let why = printable_error(&why);
                (None, Some(format!("Tests: none run: {why}")))
            }
        }
    }

    /// Starts the run `wanted`, the person having said yes, once that is
    /// saved: from the files as they are now, or as they were before the
    /// turn going began.
    pub(super) fn start_run(
        &mut self,
        screen: &mut Screen<'_, '_>,
        wanted: Wanted,
        in_turn: bool,
    ) -> Result<()> {
        if self.place.runs.is_none() {
            return screen.aside(UNRECORDED);
        }
        let Some(begins) = self.begins(screen, in_turn, "run")? else {
            return Ok(());
        };
        let placed = match self.placed() {
            Ok(placed) => placed,
            Err(why) => {
                return screen.aside(&format!("(run not started: {})", printable_error(&why)));
            }
        };
        self.start_run_at(screen, wanted, &begins, &placed, None)?;
        Ok(())
    }

    /// The snapshot a `what` the person said yes to begins from, and from
    /// which files, in a few words: as they are now, or as they were
    /// before the turn going began. None where there is none, which is said.
    pub(super) fn begins(
        &mut self,
        screen: &mut Screen<'_, '_>,
        in_turn: bool,
        what: &str,
    ) -> Result<Option<(String, &'static str)>> {
        if in_turn {
            // A turn's agent is changing the files: a run begins before it.
            return match self.files.begun_before() {
                Some(before) => Ok(Some((
                    before.to_owned(),
                    "as they were before this turn began",
                ))),
                None => screen
                    .aside(&format!(
                        "({what} not started: no snapshot of the files was taken before this \
                         turn began; ask again when it has ended)"
                    ))
                    .map(|()| None),
            };
        }
        match self.look(screen)? {
            Some(now) => Ok(Some((now, "as they are now"))),
            None => {
                let why = self.files.why();
                screen
                    .aside(&format!(
                        "({what} not started: no snapshot of the files here: {why})"
                    ))
                    .map(|()| None)
            }
        }
    }

    /// Where a run's checkout is made from.
    pub(super) fn placed(&self) -> Result<Placed> {
        let store = self.store()?;
        let (top, within) = store.whereabouts()?;
        Ok(Placed {
            store: store.dir().to_owned(),
            top,
            within,
            head: store.head(),
            rules: store.rules()?,
        })
    }

    /// Starts the run `wanted` from the snapshot `base`, as the files were
    /// `from` says, once that is saved: as one of the evaluation `eval`,
    /// where it is one's. Its number, or none when it did not start, which
    /// is said.
    pub(super) fn start_run_at(
        &mut self,
        screen: &mut Screen<'_, '_>,
        wanted: Wanted,
        (base, from): &(String, &'static str),
        placed: &Placed,
        eval: Option<usize>,
    ) -> Result<Option<usize>> {
        let Some(runs) = self.place.runs.clone() else {
            return screen.aside(UNRECORDED).map(|()| None);
        };
        let id = self.runs.len() + 1;
        // Signed with the agent's name as the chat knows it, until it says its own.
        let mut row = json!({ "run": id, "runAgent": wanted.agent, "runSigned": wanted.name,
            "runTask": wanted.task, "runBase": base });
        row = changes::with(row, "runModel", wanted.model.as_deref());
        row = changes::with(row, "runTest", wanted.test.as_deref());
        if let (Some(eval), Some(fields)) = (eval, row.as_object_mut()) {
            fields.insert("runEval".to_owned(), json!(eval));
        }
        if self.record.checkpoint(row).is_err() {
            screen.aside("(run did not start: its approval could not be saved)")?;
            return Ok(None);
        }
        let memories = wanted.memories;
        let start = Start {
            id,
            agent: wanted.agent.clone(),
            model: wanted.model,
            task: Block::before(memories.as_ref(), wanted.task.clone()),
            base: base.clone(),
            home: runs.join(id.to_string()),
            store: placed.store.clone(),
            top: placed.top.clone(),
            within: placed.within.clone(),
            head: placed.head.clone(),
            rules: placed.rules.clone(),
        };
        let mut run = fresh(wanted.agent, wanted.task, base.clone(), "starting");
        run.signed = Some(wanted.name.clone());
        run.eval = eval;
        run.test = wanted.test;
        let started = match (self.place.run)(start) {
            Ok(worker) => {
                screen.aside(&format!(
                    "(run #{id} · {} · starting, from the files {from})",
                    wanted.name
                ))?;
                run.worker = Some(worker);
                run.busy = true;
                run.began = Some(Instant::now());
                if let Some(block) = &memories {
                    self.gave(&format!("run #{id} · {}", wanted.name), block);
                }
                true
            }
            Err(why) => {
                run.state = failed(&format!("{why:#}"), false);
                self.record.write(json!({ "run": id, "runEnd": run.state }));
                screen.aside(&format!("(run #{id} · {})", run.state))?;
                false
            }
        };
        self.runs.push(Beside::Run(Box::new(run)));
        Ok(started.then_some(id))
    }

    /// Sends run `id` back to work with `message`, its turn having ended
    /// and its agent being there still.
    fn send_back(&mut self, screen: &mut Screen<'_, '_>, id: usize, message: &str) -> Result<()> {
        let full = self.at_work() >= AT_ONCE;
        let Some(run) = among(&mut self.runs, id) else {
            return screen.aside(NO_SUCH_RUN);
        };
        let by = run.by().to_owned();
        let why = match &run.worker {
            _ if run.discarded => Some("was discarded"),
            _ if run.busy => Some("is still at work"),
            None => Some("has no agent now: it cannot be sent a message"),
            Some(_) => None,
        };
        if let Some(why) = why {
            return screen.aside(&format!("(run #{id} {why})"));
        }
        if full {
            return screen.aside(FULL);
        }
        let message = lines(message.trim());
        if let Some(worker) = &run.worker {
            worker.prompt(message.clone());
        }
        run.sent.push(message.clone());
        run.busy = true;
        run.began = Some(Instant::now());
        run.state = "working".to_owned();
        run.said.clear();
        // An evaluation of it is compared again once this turn is.
        let eval = run.eval;
        if let Some(eval) = self.evals.iter_mut().find(|one| Some(one.number) == eval) {
            eval.compared = false;
        }
        let line = format!("The developer sent run #{id} ({by}) back to work with: {message}");
        screen.aside(&format!("(run #{id} · {by} · sent back to work)"))?;
        self.record.push(
            Entry::Told(line.clone()),
            json!({ "run": id, "runSent": message, "told": line }),
        );
        Ok(())
    }

    /// Takes what run `id` says of itself.
    pub(super) fn run_event(
        &mut self,
        screen: &mut Screen<'_, '_>,
        id: usize,
        update: Update,
        writing: bool,
    ) -> Result<()> {
        let closed = self.input_closed;
        let Some(run) = among(&mut self.runs, id) else {
            return Ok(());
        };
        // What one that was discarded still had to say is of a copy that is gone.
        if run.discarded {
            return Ok(());
        }
        match update {
            Update::Working { title, model } => {
                let signed = match model {
                    Some(model) => format!("{title} · {model}"),
                    None => title,
                };
                if run.state != STOPPING {
                    run.state = "working".to_owned();
                }
                let state = run.state.clone();
                screen.aside(&format!("(run #{id} · {signed} · {state})"))?;
                if run.signed.as_deref() != Some(signed.as_str()) {
                    self.record.write(json!({ "run": id, "runSigned": signed }));
                    run.signed = Some(signed);
                }
            }
            Update::Heard(update) => {
                run.heard(&update);
                if let protocol::SessionUpdate::UsageUpdate(usage) = &*update {
                    run.spent.heard(usage, now());
                    let agent = run.agent.clone();
                    if let Some(used) = Use::of(&mut self.used, &agent, &agent, Role::Runner) {
                        used.heard(usage, now());
                    }
                }
            }
            Update::Asks(request, params) => {
                let mut ask = Ask::new(request, &params, run.drawing.tool_called(&params));
                let answerable = !ask.options.is_empty() && !closed && run.state != STOPPING;
                if !answerable {
                    // Nothing the person could pick, or nobody to pick it.
                    if let Some(worker) = &run.worker {
                        worker.answer(ask.id, acp::cancelled());
                    }
                    return Ok(());
                }
                ask.title = format!("{}{}", asking(id, run.by()), ask.title);
                run.requests += 1;
                if let Some(waiting) = self.review_approval.take() {
                    screen.aside(&waiting.cancelled_for("a run's"))?;
                }
                self.asked += 1;
                ask.order = self.asked;
                self.asks.push_back((id, ask));
            }
            Update::Ended { result, files } => {
                let state = match &result {
                    Ok(answer) => ended(answer),
                    Err(refusal) => failed(&refusal.message, false),
                };
                let agent = run.agent.clone();
                // One that said nothing of its use is counted as saying so.
                let usage = result
                    .as_ref()
                    .ok()
                    .and_then(|answer| answer.usage.as_ref());
                run.spent.count(usage);
                if let Some(used) = Use::of(&mut self.used, &agent, &agent, Role::Runner) {
                    used.count(usage);
                }
                self.run_over(screen, id, state, Some(files), writing)?;
            }
            Update::Gone { state, files } => {
                // Its thread has said its last: this does not wait on it.
                let had = run.worker.take().is_some();
                self.asks.retain(|(asking, _)| *asking != id);
                if run.busy {
                    return self.run_over(screen, id, state, files, writing);
                }
                // Its turn had ended: how that ended is how it stands.
                if let Some(Ok(now)) = files
                    && run.result.as_deref() != Some(now.as_str())
                {
                    run.result = Some(now.clone());
                    self.record.write(json!({ "run": id, "runResult": now }));
                }
                if had {
                    screen.aside(&format!(
                        "(run #{id} has no agent now: its copy stays until /discard {id})"
                    ))?;
                }
            }
        }
        Ok(())
    }

    /// Draws and records the end of a turn of run `id`, or of the run in
    /// the middle of one, as `state`: what its agent said, and what it
    /// changed in its copy, from the snapshot of its files then.
    fn run_over(
        &mut self,
        screen: &mut Screen<'_, '_>,
        id: usize,
        state: String,
        files: Option<Result<String, String>>,
        writing: bool,
    ) -> Result<()> {
        self.asks.retain(|(asking, _)| *asking != id);
        let Some(run) = among(&mut self.runs, id) else {
            return Ok(());
        };
        run.busy = false;
        if let Some(began) = run.began.take() {
            run.worked += began.elapsed();
        }
        run.state.clone_from(&state);
        let back = match run.worker {
            Some(_) => format!("; /run {id} = <message> sends it back to work"),
            None => String::new(),
        };
        if let Some(Ok(now)) = &files {
            run.result = Some(now.clone());
        }
        let (by, task, base) = (run.by().to_owned(), run.task.clone(), run.base.clone());
        let (agent, said) = (run.agent.clone(), std::mem::take(&mut run.said));
        let drawn = std::mem::take(&mut run.drawn);
        run.drawing = Drawing::default();
        let signed = format!("{by} · run #{id}");
        // Its turn whole, in one block: never a line of it among another's.
        screen.note(&format!("[{signed} · {state}]"))?;
        for line in String::from_utf8_lossy(&drawn).lines() {
            screen.note(&format!("  | {line}"))?;
        }
        let said = lines(said.trim_end());
        // What it changed, for the person and for each agent told of it.
        let changed = match &files {
            Some(Ok(now)) => match self.store().and_then(|store| store.changes(&base, now)) {
                Ok(changes) => Ok(Some(changes)),
                Err(why) => Err(printable_error(&why)),
            },
            Some(Err(why)) => Err(why.clone()),
            // Its copy was never made.
            None => Ok(None),
        };
        if let Some(run) = among(&mut self.runs, id) {
            run.files = named(&changed);
        }
        let told = match &changed {
            Ok(Some(changes)) if changes.is_empty() => {
                screen.note(&format!("(run #{id} changed no file in its copy)"))?;
                "It changed no file in its own copy of the repository.".to_owned()
            }
            Ok(Some(changes)) => {
                let named = changes::named(changes, &BTreeSet::new());
                let files = some(changes.len(), "file");
                screen.note(&format!("(run #{id} changed {files} in its copy: {named})"))?;
                screen.hint(&format!(
                    "(/diff {id} shows them; /keep {id} puts them here, asking first; /discard \
                     {id} deletes the copy{back})\n"
                ))?;
                format!(
                    "In its own copy of the repository it changed {files}: {named}. None of \
                     that is in the developer's folder unless they keep it."
                )
            }
            Ok(None) => "Its own copy of the repository was not made.".to_owned(),
            Err(why) => {
                screen.note(&format!(
                    "(run #{id}: its files could not be recorded: {why})"
                ))?;
                "What it changed in its own copy of the repository could not be recorded."
                    .to_owned()
            }
        };
        // A turn in which its agent said nothing has no line for it.
        let mut text = format!("Run task: {task}\n{state}\n");
        if !said.is_empty() {
            text.push_str(&said);
            text.push('\n');
        }
        text.push_str(&told);
        let mut row =
            json!({ "run": id, "runEnd": state, "runBy": agent, "signed": signed, "text": text });
        let (measured, test) = among(&mut self.runs, id).map_or_default(|run| {
            let used = json!({ "said": run.spent.said, "unsaid": run.spent.unsaid,
                "tokens": run.spent.tokens });
            let measured = run.eval.map(|_| (run.worked.as_secs(), run.requests, used));
            (measured, run.test.clone())
        });
        // What an evaluation compares of it is kept for it reopened.
        if let (Some((worked, requests, used)), Some(fields)) = (measured, row.as_object_mut()) {
            fields.insert("runWorked".to_owned(), json!(worked));
            fields.insert("runRequests".to_owned(), json!(requests));
            fields.insert("runUsed".to_owned(), used);
        }
        let result = files.and_then(Result::ok);
        let row = changes::with(row, "runResult", result.as_deref());
        self.record.push(
            Entry::Agent {
                by: signed,
                text,
                files: Vec::new(),
                review: true,
                beside: Some(id),
            },
            row,
        );
        // Its files as the turn left them are tested, where the project
        // names its tests: earlier tests of it end.
        if let (Some(result), Some(test)) = (result, test) {
            let started = self.start_tests(&test, &result);
            if let Some(run) = among(&mut self.runs, id) {
                match started {
                    Ok(worker) => run.testing = Some(worker),
                    Err(why) => {
                        run.testing = None;
                        screen.note(&format!("(run #{id}'s tests could not start: {why})"))?;
                        self.run_tested_as(id, &result, Err(why));
                    }
                }
            }
        }
        if writing {
            screen.note(&format!("[Writer · {}]", self.working()))?;
        }
        Ok(())
    }

    /// Starts the project's tests, `command`, on the files the snapshot
    /// `snapshot` holds, in a checkout of their own: their worker, or why
    /// they did not start.
    pub(super) fn start_tests(
        &mut self,
        command: &str,
        snapshot: &str,
    ) -> Result<testing::Worker, String> {
        let unread = |why: anyhow::Error| printable_error(&why);
        let Some(runs) = self.place.runs.clone() else {
            return Err("this chat keeps no runs".to_owned());
        };
        let placed = self.placed().map_err(unread)?;
        self.jobs += 1;
        let job = self.jobs;
        let start = testing::Start {
            job,
            command: command.to_owned(),
            snapshot: snapshot.to_owned(),
            home: runs.join(format!("tests-{job}")),
            store: placed.store,
            top: placed.top,
            within: placed.within,
            head: placed.head,
            rules: placed.rules,
            limit: testing::LIMIT,
        };
        (self.place.test)(start).map_err(unread)
    }

    /// Takes how the tests numbered `job` ended, where they were a run's
    /// on its last files: said, and kept. Whether they were a run's.
    pub(super) fn run_tested(
        &mut self,
        screen: &mut Screen<'_, '_>,
        job: usize,
        ended: Result<Tests, String>,
    ) -> Result<bool> {
        let found = self
            .runs
            .iter_mut()
            .enumerate()
            .find_map(|(index, one)| match one {
                Beside::Run(run)
                    if run.testing.as_ref().is_some_and(|tests| tests.job() == job) =>
                {
                    Some((index + 1, run))
                }
                _ => None,
            });
        let Some((id, run)) = found else {
            return Ok(false);
        };
        let Some(tests) = run.testing.take() else {
            return Ok(false);
        };
        let tested = tests.snapshot().to_owned();
        // Its thread has sent its last: this does not wait on it.
        drop(tests);
        let said = match &ended {
            Ok(tests) => {
                let mut said = vec![format!(
                    "(run #{id}'s tests {}, in {})",
                    tests.ended,
                    super::evals::spent(tests.took)
                )];
                if tests.passed != Some(true) && !tests.last.is_empty() {
                    said.push("  the last lines they printed:".to_owned());
                    said.extend(tests.last.iter().map(|line| format!("  | {line}")));
                }
                said
            }
            Err(why) if why == testing::STOPPED => {
                vec![format!("(run #{id}'s tests were stopped)")]
            }
            Err(why) => vec![format!("(run #{id}'s tests did not run: {why})")],
        };
        for line in said {
            screen.note(&line)?;
        }
        self.run_tested_as(id, &tested, ended);
        Ok(true)
    }

    /// Keeps, and records, that the tests of run `id` on its files as the
    /// snapshot `tested` holds them ended as `ended` says.
    fn run_tested_as(&mut self, id: usize, tested: &str, ended: Result<Tests, String>) {
        self.record.write(json!({ "run": id, "runTested": tested,
            "runTests": tests_row(&ended) }));
        if let Some(run) = among(&mut self.runs, id) {
            run.tests = Some((tested.to_owned(), ended));
        }
    }

    /// Names what each run changed in its copy where its record says how
    /// its files ended but nothing has named them: as for the runs of a
    /// chat reopened. What cannot be read is left unnamed.
    pub(super) fn runs_named(&mut self) {
        let unnamed: Vec<(usize, String, String)> = self
            .runs
            .iter()
            .enumerate()
            .filter_map(|(index, one)| match one {
                Beside::Run(run) if run.files.is_none() => {
                    Some((index + 1, run.base.clone(), run.result.clone()?))
                }
                _ => None,
            })
            .collect();
        if unnamed.is_empty() || self.opened().is_err() {
            return;
        }
        for (id, base, result) in unnamed {
            let changed = self.store().and_then(|store| store.changes(&base, &result));
            if let (Ok(changes), Some(run)) = (changed, among(&mut self.runs, id)) {
                run.files = named(&Ok(Some(changes)));
            }
        }
    }

    /// The snapshot of run `id`'s files as they were last recorded: taken
    /// now where none was, as for a run a chat reopened finds interrupted.
    fn result_of(&mut self, id: usize) -> Result<String> {
        let run = self.a_run(id).context("no such run")?;
        if let Some(result) = &run.result {
            return Ok(result.clone());
        }
        if run.worker.is_some() {
            bail!("its files are recorded when its turn ends");
        }
        let home = self
            .place
            .runs
            .as_ref()
            .context("this chat keeps no runs")?;
        let (tree, own) = made_in(&home.join(id.to_string()));
        if !tree.is_dir() {
            bail!("its copy is gone");
        }
        self.opened()?;
        let store = self.store()?;
        let (_, within) = store.whereabouts()?;
        let view = (self.place.view)(&tree, store.dir(), &own)?;
        let files = Store::apart(store.dir(), &tree, &within, &own, view)?;
        let now = files.take(&mut || ())?;
        self.record.write(json!({ "run": id, "runResult": now }));
        if let Some(run) = among(&mut self.runs, id) {
            run.result = Some(now.clone());
        }
        Ok(now)
    }

    /// The run a command names by `number`, when it can be worked with:
    /// its number. What is wrong is said.
    fn named_run(&mut self, screen: &mut Screen<'_, '_>, number: &str) -> Result<Option<usize>> {
        let found = numbered(number).and_then(|id| Some((id, self.a_run(id)?)));
        match found {
            None => screen.aside(NO_SUCH_RUN).map(|()| None),
            Some((id, run)) if run.discarded => screen
                .aside(&format!("(run #{id} was discarded: its copy is deleted)"))
                .map(|()| None),
            Some((id, _)) => Ok(Some(id)),
        }
    }

    /// Shows what the run `rest` names has changed in its copy since it
    /// began: each file, or how the one named after it changed.
    pub(super) fn diff(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        let (number, file) = match rest.split_once(char::is_whitespace) {
            Some((number, file)) => (number, file.trim()),
            None => (rest, ""),
        };
        if number.is_empty() {
            return screen.aside("Usage: /diff <run's number> [file]");
        }
        let Some(id) = self.named_run(screen, number)? else {
            return Ok(());
        };
        let result = match self.result_of(id) {
            Ok(result) => result,
            Err(why) => {
                return screen.aside(&format!(
                    "(run #{id} has no record of its files to show: {})",
                    printable_error(&why)
                ));
            }
        };
        let Some(run) = self.a_run(id) else {
            return Ok(());
        };
        let (name, base, busy) = (run.name(id), run.base.clone(), run.busy);
        let store = match self.opened().and_then(|()| self.store()) {
            Ok(store) => store,
            Err(why) => return changes::unread(screen, &why),
        };
        // At work again, it has changed more than its last turn's end holds.
        let so_far = if busy {
            ", as its last turn left them"
        } else {
            ""
        };
        if !file.is_empty() {
            let Some(path) = self.inside(file) else {
                return screen.aside(&format!(
                    "(`{}` is no file in this folder)",
                    printable(file)
                ));
            };
            return match drawn(store, &path, (&base, &result), false) {
                Ok(Some(drawn)) => {
                    let mut shown = vec![(format!("In the copy of {name}{so_far}:"), false)];
                    shown.extend(drawn.into_iter().map(|line| (line, false)));
                    screen.listed(&shown)
                }
                Ok(None) => {
                    screen.aside(&format!("(`{}` did not change in {name})", printable(file)))
                }
                Err(why) => changes::unread(screen, &why),
            };
        }
        let changes = match store.changes(&base, &result) {
            Ok(changes) => changes,
            Err(why) => return changes::unread(screen, &why),
        };
        if changes.is_empty() {
            return screen.aside(&format!("({name} changed no file in its copy{so_far})"));
        }
        let files = some(changes.len(), "file");
        let mut shown = vec![(
            format!("{name} changed {files} in its copy{so_far}:"),
            false,
        )];
        shown.extend(changes::rows(&changes, &BTreeSet::new()));
        shown.push((
            format!(
                "/diff {id} <file> shows how one changed; /keep {id} puts them here, asking \
                 first."
            ),
            false,
        ));
        screen.listed(&shown)
    }

    /// Shows what keeping the work of the run `rest` names would change in
    /// the files here, merged with what they have become since it began,
    /// and asks whether to. ⚠ Changes that do not go together are shown,
    /// and nothing is put in place.
    pub(super) fn keep(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        if rest.is_empty() {
            return screen.aside("Usage: /keep <run's number>");
        }
        let Some(id) = self.named_run(screen, rest)? else {
            return Ok(());
        };
        if self.a_run(id).is_some_and(|run| run.busy) {
            return screen.aside(&format!(
                "(run #{id} is still at work: wait for it, or /stop {id})"
            ));
        }
        let Some(now) = self.look(screen)? else {
            return self.no_snapshot(screen);
        };
        let result = match self.result_of(id) {
            Ok(result) => result,
            Err(why) => {
                return screen.aside(&format!(
                    "(run #{id} has no record of its files to keep: {})",
                    printable_error(&why)
                ));
            }
        };
        let Some(run) = self.a_run(id) else {
            return Ok(());
        };
        let (name, base) = (run.name(id), run.base.clone());
        if result == base {
            return screen.aside(&format!(
                "({name} changed no file in its copy: nothing to keep)"
            ));
        }
        let store = match self.store() {
            Ok(store) => store,
            Err(why) => return changes::unread(screen, &why),
        };
        let merged = store.merged(&base, &now, &result, &format!("run-{id}"));
        let merged = match merged {
            Ok(Merged::Clean(merged)) => merged,
            Ok(Merged::Conflicts(marked, files)) => {
                let shown = conflicts(store, id, &name, &marked, &files);
                return screen.listed(&shown);
            }
            Err(why) => return changes::unread(screen, &why),
        };
        let read = store.changes(&now, &merged).and_then(|changes| {
            let refused = store.refused(&now, paths(&changes))?;
            Ok((changes, refused))
        });
        let (changes, refused) = match read {
            Ok(read) => read,
            Err(why) => return changes::unread(screen, &why),
        };
        if changes.is_empty() {
            return screen.aside(&format!(
                "(what {name} changed is in the files here already: nothing to keep)"
            ));
        }
        let mut lines = vec![(format!("To keep what {name} changed:"), false)];
        for change in changes.iter().take(changes::LISTED) {
            let what = match (refused.get(&change.path), change.how) {
                (Some(why), _) => format!("stays as it is: {}", printable(why)),
                (None, How::Added) => format!("is added{}", counted(change)),
                (None, How::Deleted) => "is deleted".to_owned(),
                (None, How::Changed) => format!("is changed{}", counted(change)),
            };
            lines.push((format!("  {}  {what}", shown(&change.path)), false));
        }
        lines.extend(changes::more(changes.len(), changes::LISTED));
        if now != base {
            let since = "The files here have changed since it began: its changes are merged \
                         with them.";
            lines.push((since.to_owned(), false));
        }
        screen.listed(&lines)?;
        let paths = changes::unrefused(changes, &refused);
        let Some(these) = changes::these_files(paths.len()) else {
            return screen.aside("(no file would change: nothing to keep)");
        };
        screen.aside(&format!(
            "? Keep {these}? yes changes them here; no leaves every file as it is"
        ))?;
        self.pending = Some(Pending::now(Asked::Keep(Keeping {
            run: id,
            merged,
            shown: now,
            paths,
        })));
        Ok(())
    }

    /// Puts a run's work in the files, the person having said yes, if they
    /// are still as they were shown. ⚠ They are snapshotted first, so
    /// `/undo` takes it back, and each agent is told with what it missed.
    pub(super) fn keep_put(&mut self, screen: &mut Screen<'_, '_>, plan: Keeping) -> Result<()> {
        let id = plan.run;
        let Some(was) = self.look(screen)? else {
            let why = self.files.why();
            return screen.note(&format!(
                "(nothing was kept: no snapshot of the files could be taken first: {why})"
            ));
        };
        let run = self.a_run(id).filter(|run| !run.discarded);
        let (Some(run), Ok(store), true) = (run, self.store(), was == plan.shown) else {
            return screen
                .note("(nothing was kept: the files changed after you were shown what would be)");
        };
        let (name, by, task) = (run.name(id), run.by().to_owned(), run.task.clone());
        let left = match store.put_back(&plan.merged, &was, &plan.paths) {
            Ok(left) => left,
            Err(why) => {
                return screen.note(&format!("(nothing was kept: {})", printable_error(&why)));
            }
        };
        let now = self.snapshot(screen)?;
        let (kept, not) = changes::sorted(&plan.paths, &left);
        if kept.is_empty() {
            return screen.note(&format!("(no file was kept: {})", most(&not)));
        }
        let files = some(kept.len(), "file");
        let mut line = format!(
            "The developer kept the work of {name} in the files here, changing {files}: {}",
            most(&kept)
        );
        if !not.is_empty() {
            line.push_str(&format!("; not kept: {}", most(&not)));
        }
        let row = json!({ "keep": id, "signed": by, "asked": task, "was": was });
        let row = changes::with(row, "snapshot", now.as_deref());
        self.tell(screen, line, row)?;
        if let Some(run) = among(&mut self.runs, id) {
            run.kept = true;
        }
        self.after(screen, now.as_deref(), Some("/undo"))?;
        self.eval_kept(screen, id)
    }

    /// Asks whether to delete the copy of the run `rest` names.
    pub(super) fn discard(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        if rest.is_empty() {
            return screen.aside("Usage: /discard <run's number>");
        }
        let Some(id) = self.named_run(screen, rest)? else {
            return Ok(());
        };
        let Some(run) = self.a_run(id) else {
            return Ok(());
        };
        let first = match (run.busy, run.worker.is_some()) {
            (true, _) => "stops it, then ",
            (false, true) => "ends its agent, then ",
            (false, false) => "",
        };
        let kept = if run.kept {
            "what was kept of it here stays"
        } else {
            "nothing of it was kept here"
        };
        screen.aside(&format!(
            "? Discard {}? yes {first}deletes its copy ({kept}); no leaves it",
            run.name(id)
        ))?;
        self.pending = Some(Pending::now(Asked::Discard(vec![id])));
        Ok(())
    }

    /// Deletes the copy of run `id`, the person having said yes: its agent
    /// is stopped first, if it has one.
    pub(super) fn discarded(&mut self, screen: &mut Screen<'_, '_>, id: usize) -> Result<()> {
        let Some(home) = self
            .place
            .runs
            .as_ref()
            .map(|runs| runs.join(id.to_string()))
        else {
            return Ok(());
        };
        let Some(run) = among(&mut self.runs, id) else {
            return Ok(());
        };
        // ⚠ Its agent and all it started have ended before a file goes, and
        // its tests with what they started.
        drop(run.worker.take());
        drop(run.testing.take());
        if std::mem::take(&mut run.busy) {
            run.state = STOPPED.to_owned();
            run.began = None;
        }
        self.asks.retain(|(asking, _)| *asking != id);
        if let Err(why) = delete(&home) {
            return screen.note(&format!(
                "(run #{id} is stopped, but its copy could not be deleted: {}; it is in {})",
                printable(&why.to_string()),
                shown(&home)
            ));
        }
        if let Some(run) = among(&mut self.runs, id) {
            run.discarded = true;
        }
        self.record.write(json!({ "discard": id }));
        screen.note(&format!("(run #{id} discarded: its copy is deleted)"))?;
        self.eval_discarded(screen, id)
    }

    /// Takes `line` as the person's answer to the permission request of a
    /// run that is shown, the first of those waiting.
    pub(super) fn answer_run(&mut self, screen: &mut Screen<'_, '_>, line: &str) -> Result<()> {
        let Some((id, ask)) = self.asks.front() else {
            return Ok(());
        };
        let Some(option) = ask.answered(screen, line)? else {
            return Ok(());
        };
        let outcome = acp::selected(option);
        if let Some(worker) = self.a_run(*id).and_then(|run| run.worker.as_ref()) {
            worker.answer(ask.id.clone(), outcome);
        }
        self.asks.pop_front();
        Ok(())
    }

    /// Refuses every permission request a run waits on: nobody is left to
    /// answer one.
    pub(super) fn refuse_runs(&mut self) {
        for (id, ask) in std::mem::take(&mut self.asks) {
            if let Some(worker) = self.a_run(id).and_then(|run| run.worker.as_ref()) {
                worker.answer(ask.id, acp::cancelled());
            }
        }
    }
}

impl Run {
    /// Whose run it is and what was asked of it, as a line names it.
    fn name(&self, id: usize) -> String {
        changes::run_named(self.by(), id, &self.task)
    }
}

/// Deletes the folder `home`, a run's own or all of a chat's runs, with
/// what is in it; one that is not there is deleted already. ⚠ Only once no
/// agent is left that could write there: a folder an agent left closed to
/// its owner is opened first, and no link is followed.
pub(crate) fn delete(home: &Path) -> std::io::Result<()> {
    let gone = |deleted: std::io::Result<()>| match deleted {
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Ok(()),
        deleted => deleted,
    };
    match gone(std::fs::remove_dir_all(home)) {
        Err(why) if why.kind() == std::io::ErrorKind::PermissionDenied => {
            open_up(home);
            gone(std::fs::remove_dir_all(home))
        }
        deleted => deleted,
    }
}

/// Lets their owner list, enter and change each folder under `folder`,
/// and it: what cannot be changed is left, for the deleting to name.
fn open_up(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let Ok(found) = folder.symlink_metadata() else {
            return;
        };
        // ⚠ A link is no folder here: what it names is not this run's.
        if !found.is_dir() {
            return;
        }
        let mut allowed = found.permissions();
        allowed.set_mode(allowed.mode() | 0o700);
        let _ = std::fs::set_permissions(folder, allowed);
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            open_up(&entry.path());
        }
    }
    #[cfg(not(unix))]
    let _ = folder;
}

/// The lines `change` added and removed, in brackets after a space, where
/// it is of text.
fn counted(change: &Change) -> String {
    match (change.how, change.lines) {
        (_, None) => " (not text)".to_owned(),
        (How::Added, Some((came, _))) => format!(" (+{came})"),
        (How::Changed, Some((0, 0))) => " (its permissions)".to_owned(),
        (_, Some((came, left))) => format!(" (+{came} -{left})"),
    }
}

/// What is shown of a run's work that does not go together with what the
/// files here have become: each of `files`, with both sides as the
/// snapshot `marked` marks them.
fn conflicts(
    store: &Store,
    id: usize,
    name: &str,
    marked: &str,
    files: &[PathBuf],
) -> Vec<(String, bool)> {
    let mut lines = vec![(
        format!(
            "What {name} changed does not go together with what the files here have become \
             since it began, in {}:",
            some(files.len(), "file")
        ),
        false,
    )];
    for path in files.iter().take(CONFLICTS) {
        lines.push((format!("  {}", shown(path)), false));
        let held = store.read(marked, path, changes::SHOWN).ok().flatten();
        let text = held.map(|held| String::from_utf8_lossy(&held).into_owned());
        let sides = text.as_deref().map_or_default(both_sides);
        if sides.is_empty() {
            let how = "    (one side changed it and the other deleted it, or it is not text)";
            lines.push((how.to_owned(), false));
        }
        lines.extend(sides.into_iter().map(|line| (line, false)));
    }
    lines.extend(changes::more(files.len(), CONFLICTS));
    lines.push((
        format!(
            "Nothing was changed. `yours` is the files here; /diff {id} <file> shows the run's \
             side. Change the files here, or send it back with /run {id} = <message>, then \
             /keep {id} again."
        ),
        false,
    ));
    lines
}

/// The lines of `text` that Git marked as changed two ways, from each
/// `<<<<<<<` to its `>>>>>>>`, as far as `MARKED` lines go.
fn both_sides(text: &str) -> Vec<String> {
    let mut sides = Vec::new();
    let mut inside = false;
    let mut more = 0usize;
    for line in text.lines() {
        inside |= line.starts_with("<<<<<<< ");
        if inside {
            if sides.len() < MARKED {
                sides.push(format!("    {}", lines(line)));
            } else {
                more += 1;
            }
        }
        if line.starts_with(">>>>>>> ") {
            inside = false;
        }
    }
    if more > 0 {
        sides.push(format!("    ({more} more lines marked so)"));
    }
    sides
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reopened chat has each run under its number among the reviews,
    /// standing as the record last said: none is started again.
    #[test]
    fn reopening_keeps_runs_under_their_numbers_as_the_record_left_them() {
        let all = super::super::restore(&[
            json!({"run":1,"runAgent":"first","runTask":"add a test","runBase":"b1","runModel":"small"}),
            json!({"run":1,"runSigned":"First · Small"}),
            json!({"run":1,"runEnd":"finished","runBy":"first","runResult":"r1","text":"done"}),
            json!({"reviewRun":2,"reviewAgent":"second","reviewTask":"look at save"}),
            json!({"run":3,"runAgent":"third","runTask":"fix it","runBase":"b3"}),
            json!({"run":3,"runSigned":"Third"}),
            json!({"run":1,"runSent":"and the docs"}),
            json!({"run":4,"runAgent":"fourth","runTask":"tidy","runBase":"b4"}),
            json!({"run":4,"runEnd":"failed (its agent offers no choice of model)"}),
            json!({"keep":1,"was":"w","snapshot":"s","told":"kept"}),
            json!({"discard":4}),
            // No run is under a review's number, nor under one not reached.
            json!({"keep":2}),
            json!({"run":9,"runAgent":"ninth","runTask":"never","runBase":"b9"}),
        ]);
        assert_eq!(all.len(), 4);
        assert!(all.iter().all(|one| !one.busy()));
        let lines: Vec<String> = all
            .iter()
            .enumerate()
            .filter_map(|(index, one)| match one {
                Beside::Run(run) => Some(run.listed(index + 1, false)),
                Beside::Review(_) => None,
            })
            .collect();
        assert_eq!(
            lines,
            [
                "#1 · run · First · Small · interrupted, kept  add a test",
                "#3 · run · Third · interrupted  fix it",
                "#4 · run · fourth · discarded  tidy",
            ]
        );
        let Some(Beside::Run(first)) = all.first() else {
            panic!("the first is a run");
        };
        assert_eq!(first.result.as_deref(), Some("r1"));
        assert_eq!(first.base, "b1");
        assert!(first.worker.is_none());
    }

    #[test]
    fn the_lines_marked_as_changed_two_ways_are_shown_and_no_others() {
        let text = "a\n<<<<<<< yours\none\n=======\nuno\n>>>>>>> run-2\nb\n<<<<<<< yours\nx\n";
        assert_eq!(
            both_sides(text),
            [
                "    <<<<<<< yours",
                "    one",
                "    =======",
                "    uno",
                "    >>>>>>> run-2",
                "    <<<<<<< yours",
                "    x",
            ]
        );
        assert!(both_sides("a\nb\n").is_empty());
        let long = format!("<<<<<<< yours\n{}>>>>>>> run-1\n", "l\n".repeat(40));
        let shown = both_sides(&long);
        assert_eq!(shown.len(), MARKED + 1);
        assert_eq!(shown.last().unwrap(), "    (12 more lines marked so)");
    }
}
