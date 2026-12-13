//! Runs: an agent given a task of its own in a checkout of its own, beside
//! the chat, whose work the developer then keeps or discards. ⚠ Nothing a
//! run changes reaches the developer's folder until they say yes to it.

mod keeping;
mod types;
mod worker;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::{Value, json};

use crate::acp::{self, protocol};
use crate::output::{printable, printable_error};
use crate::text;

use super::changes::{self, some};
use super::memories::Block;
use super::reviews::{Approval, ended, failed};
use super::snapshots::Change;
use super::testing::{self, STOPPING, Tests};
use super::{
    Ask, Beside, Chat, Drawing, Entry, Role, Screen, Target, Use, addressed, board, lines, now,
    record, settings,
};

pub use types::{Start, Update, View};
pub use worker::Worker;
pub(super) use worker::{Origin, laid_out};

/// The most runs at work at once.
pub(super) const AT_ONCE: usize = 3;

/// How a run stands whose end the chat's record does not hold.
const INTERRUPTED: &str = "interrupted";

/// Why a run ends whose agent has gone.
const DISCONNECTED: &str = "its agent disconnected";

/// What a run's agent can reach, as the person is told before one starts.
pub(super) const REACH: &str = "works in a copy of this repository of its own, with its whole history. \
    This folder's files are there as they are when it starts, uncommitted changes included, \
    or as they were before the turn going began; the rest of the repository is as the last \
    commit has it. .env-prefixed files and credentials.json are there only as a commit holds \
    them. It is not closed off: it runs as you run it, signed in as you are, and can reach what \
    you can. What it changes in that copy comes here only if you keep it.";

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
        super::turn::said_in(&mut self.said, update);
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

/// Says what run `id` changed in its copy: what each agent is told of it.
fn changes_told(
    screen: &mut Screen<'_, '_>,
    id: usize,
    changed: &Result<Option<Vec<Change>>, String>,
    back: &str,
) -> Result<String> {
    match changed {
        Ok(Some(changes)) if changes.is_empty() => {
            screen.note(&format!("(run #{id} changed no file in its copy)"))?;
            Ok("It changed no file in its own copy of the repository.".to_owned())
        }
        Ok(Some(changes)) => {
            let named = changes::named(changes, &BTreeSet::new());
            let files = some(changes.len(), "file");
            screen.note(&format!("(run #{id} changed {files} in its copy: {named})"))?;
            screen.hint(&format!(
                "(/diff {id} shows them; /keep {id} puts them here, asking first; /discard \
                 {id} deletes the copy{back})\n"
            ))?;
            Ok(format!(
                "In its own copy of the repository it changed {files}: {named}. None of \
                 that is in the developer's folder unless they keep it."
            ))
        }
        Ok(None) => Ok("Its own copy of the repository was not made.".to_owned()),
        Err(why) => {
            screen.note(&format!(
                "(run #{id}: its files could not be recorded: {why})"
            ))?;
            Ok(
                "What it changed in its own copy of the repository could not be recorded."
                    .to_owned(),
            )
        }
    }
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
        row = record::with(row, "runModel", wanted.model.as_deref());
        row = record::with(row, "runTest", wanted.test.as_deref());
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
            Update::IncompleteUsage(meta) => {
                run.spent.incomplete(meta.as_ref(), now());
                if let Some(used) = Use::of(&mut self.used, &run.agent, &run.agent, Role::Runner) {
                    used.incomplete(meta.as_ref(), now());
                }
            }
            Update::Revised(chunks) => {
                run.said = super::turn::revised_text(&chunks);
                let mut drawn = Screen::apart(&mut run.drawn, std::mem::take(&mut run.drawing));
                drawn.revised(chunks)?;
                run.drawing = drawn.drawing();
            }
            Update::Withdrawn(request) => {
                let shown = self
                    .asks
                    .iter()
                    .any(|(run, ask)| *run == id && ask.id == request && ask.shown.is_some());
                self.asks
                    .retain(|(run, ask)| *run != id || ask.id != request);
                if shown {
                    screen.aside("(the agent withdrew its permission request)")?;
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
            Update::Ended {
                result,
                files,
                retired,
            } => {
                if retired {
                    run.worker.take();
                }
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
        let told = changes_told(screen, id, &changed, &back)?;
        // A turn in which its agent said nothing has no line for it.
        let mut text = format!("Run task: {task}\n{state}\n");
        if !said.is_empty() {
            text.push_str(&said);
            text.push('\n');
        }
        text.push_str(&told);
        let row =
            json!({ "run": id, "runEnd": state, "runBy": agent, "signed": signed, "text": text });
        let (row, test) = self.measured(id, row);
        let result = files.and_then(Result::ok);
        let row = record::with(row, "runResult", result.as_deref());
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
        if let (Some(result), Some(test)) = (result, test) {
            self.test_run(screen, id, &test, &result)?;
        }
        if writing {
            screen.note(&format!("[Writer · {}]", self.working()))?;
        }
        Ok(())
    }

    /// The row of run `id`'s turn with what an evaluation compares of it,
    /// kept for it reopened, and the tests the run was started with.
    fn measured(&mut self, id: usize, mut row: Value) -> (Value, Option<String>) {
        let (measured, test) = among(&mut self.runs, id).map_or_default(|run| {
            let used = json!({ "said": run.spent.said, "unsaid": run.spent.unsaid,
                "tokens": run.spent.tokens });
            let measured = run.eval.map(|_| (run.worked.as_secs(), run.requests, used));
            (measured, run.test.clone())
        });
        if let (Some((worked, requests, used)), Some(fields)) = (measured, row.as_object_mut()) {
            fields.insert("runWorked".to_owned(), json!(worked));
            fields.insert("runRequests".to_owned(), json!(requests));
            fields.insert("runUsed".to_owned(), used);
        }
        (row, test)
    }

    /// Tests run `id`'s files as its turn left them, the snapshot `result`, with the
    /// project's command `test`: earlier tests of it end.
    fn test_run(
        &mut self,
        screen: &mut Screen<'_, '_>,
        id: usize,
        test: &str,
        result: &str,
    ) -> Result<()> {
        let started = self.start_tests(test, result);
        if let Some(run) = among(&mut self.runs, id) {
            match started {
                Ok(worker) => run.testing = Some(worker),
                Err(why) => {
                    run.testing = None;
                    screen.note(&format!("(run #{id}'s tests could not start: {why})"))?;
                    self.run_tested_as(id, result, Err(why));
                }
            }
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
}
