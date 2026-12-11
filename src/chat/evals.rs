//! Evaluations: one task given to several agents or models at once, each
//! in a run of its own from the same files; the project's tests run on the
//! files as they began and on what each run left; the runs compared; and
//! what the developer keeps recorded for this folder. ⚠ Nothing starts
//! without a yes, and nothing a run changes reaches the developer's files
//! unless they keep it, as for any run.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};

use crate::acp::text;
use crate::transport::{printable, printable_error};

use super::ledger::Ledger;
use super::reviews::Approval;
use super::runs::{self, AT_ONCE, Measures, REACH, Run};
use super::testing::{self, Tests};
use super::{
    Asked, Chat, Entry, Pending, Screen, Target, addressed, board, changes, lines, now, settings,
    some,
};

/// How `/eval` is used.
const USAGE: &str = "Usage: /eval <agents or models, between commas> = <task>, or with no task \
    the last request in this chat; /eval <number> shows that evaluation's comparison";

/// What an evaluation is told that cannot start for want of a recorded chat.
const UNRECORDED: &str =
    "(an evaluation needs a recorded chat, to keep its runs' copies beside and its record)";

/// An evaluation the person asked for, until they say yes to it.
pub(super) struct Wanted {
    /// Its runs, one for each agent or model named, in order, each with
    /// how it is signed until its agent says its own name.
    runs: Vec<(runs::Wanted, String)>,
    task: String,
    /// The project's test command, as its settings named it when shown.
    test: Option<String>,
}

/// An evaluation as the chat keeps it.
pub(super) struct Eval {
    /// Its number among this folder's evaluations.
    pub(super) number: usize,
    task: String,
    /// The project's test command, where it named one.
    test: Option<String>,
    /// Its runs, by their numbers in the chat.
    runs: Vec<usize>,
    /// How the tests went on the files as it began; and those tests at work.
    before: Option<Result<Tests, String>>,
    testing: Option<testing::Worker>,
    /// Whether its runs have been compared as they last stood.
    pub(super) compared: bool,
}

impl Eval {
    /// Whether its tests of the files as it began are at work.
    pub(super) fn testing(&self) -> bool {
        self.testing.is_some()
    }

    /// Tells those tests to stop, where they are at work.
    pub(super) fn stop(&self) {
        if let Some(tests) = &self.testing {
            tests.stop();
        }
    }
}

/// The evaluations a reopened chat's record holds, as its lines left them:
/// compared already, and nothing of them at work.
pub(super) fn restore(rows: &[Value]) -> Vec<Eval> {
    let mut all: Vec<Eval> = Vec::new();
    for row in rows {
        let Some(number) = super::number_at(row, "eval") else {
            continue;
        };
        if let Some(task) = text(row, "evalTask") {
            let ids = row.get("evalRuns").and_then(Value::as_array);
            let ids = ids.into_iter().flatten().filter_map(Value::as_u64);
            all.push(Eval {
                number,
                task: lines(task),
                test: text(row, "evalTest").map(str::to_owned),
                runs: ids.filter_map(|id| usize::try_from(id).ok()).collect(),
                before: None,
                testing: None,
                compared: true,
            });
        } else if let (Some(eval), Some(before)) = (
            all.iter_mut().find(|one| one.number == number),
            row.get("evalBefore").and_then(runs::tests_read),
        ) {
            eval.before = Some(before);
        }
    }
    for eval in &mut all {
        if eval.test.is_some() && eval.before.is_none() {
            eval.before = Some(Err("the chat ended before they did".to_owned()));
        }
    }
    all
}

/// How long something took, as a person reads it: 45s, 3m 05s, 1h 02m.
pub(crate) fn spent(took: Duration) -> String {
    let seconds = took.as_secs();
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m {:02}s", seconds / 60, seconds % 60),
        _ => format!("{}h {:02}m", seconds / 3_600, seconds % 3_600 / 60),
    }
}

/// How tests went as a record's `row` says, beside how they went before as
/// `before` says, where it does: none where the row says neither.
pub(crate) fn tests_said(row: &Value, before: Option<&Value>) -> Option<String> {
    let tests = runs::tests_read(row)?;
    let before = before.and_then(runs::tests_read);
    Some(against(&tests, before.as_ref()))
}

/// How tests went on a run's files, beside how they went on the files as
/// its evaluation began, where they did.
fn against(tests: &Result<Tests, String>, before: Option<&Result<Tests, String>>) -> String {
    let tests = match tests {
        Ok(tests) => tests,
        Err(why) => return format!("tests not run ({why})"),
    };
    let was = before
        .and_then(|before| before.as_ref().ok())
        .and_then(|before| before.passed);
    let since = match (tests.passed, was) {
        (Some(false), Some(true)) => ", passing before",
        (Some(false), Some(false)) => ", as before",
        (Some(true), Some(false)) => ", failing before",
        _ => "",
    };
    format!("tests {}{since} ({})", tests.ended, spent(tests.took))
}

/// Run numbers as a line names them: #3, #3 and #4, #3, #4 and #5.
pub(super) fn numbers(ids: &[usize]) -> String {
    let named: Vec<String> = ids.iter().map(|id| format!("#{id}")).collect();
    match named.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

impl Chat<'_> {
    /// Takes what follows `/eval`: an evaluation of the agents or models
    /// named, shown first for a yes, or one already held, compared again.
    pub(super) fn eval_asked(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        if let Ok(number) = rest.trim_start_matches('#').parse::<usize>() {
            return self.show_eval(screen, number);
        }
        let named = format!("/{rest}");
        let Some((names, task)) = addressed(&named) else {
            return screen.aside(USAGE);
        };
        let names: Vec<&str> = names.split(',').collect();
        if names.iter().any(|name| name.is_empty()) {
            return screen.aside(USAGE);
        }
        if names.len() > AT_ONCE {
            return screen.aside("(an evaluation tries at most three agents or models)");
        }
        let task = match task {
            "" => match self.last_request() {
                Some(task) => task,
                None => {
                    return screen.aside(
                        "(no request in this chat yet to give them: /eval <agents or models> = \
                         <task>)",
                    );
                }
            },
            task => lines(task.trim()),
        };
        let mut targets: Vec<Target> = Vec::new();
        for name in names {
            let Some(target) = self.resolve(screen, name)? else {
                return Ok(());
            };
            if targets.contains(&target) {
                return screen.aside(&format!(
                    "(`{}` names one named before it: an evaluation tries each once)",
                    printable(name)
                ));
            }
            targets.push(target);
        }
        if let Some(why) = self.unapproved(screen, "an evaluation") {
            return screen.aside(&why);
        }
        if self.place.runs.is_none() || self.place.evaluations.is_none() {
            return screen.aside(UNRECORDED);
        }
        // Said before the person is asked: each run copies a Git working tree.
        if let Err(why) = self.opened() {
            let why = printable_error(&why);
            return screen.aside(&format!("(no evaluation can start here: {why})"));
        }
        if self.at_work() + targets.len() > AT_ONCE {
            return screen.aside(&format!(
                "(an evaluation of {} would make more than three runs at work: /runs lists \
                 them, and /stop <number> stops one)",
                some(targets.len(), "run")
            ));
        }
        let signed: Vec<String> = targets.iter().map(|one| self.signed_as(one)).collect();
        let (test, tests) =
            self.tests_named("the files it begins from, and on each run's as each turn ends");
        screen.shown(
            &format!(
                "Evaluation by {}\nEach run {REACH} All begin from the same files. No chat \
                 history is sent.\nTask:",
                signed.join(", ")
            ),
            &task,
        )?;
        screen.aside(&tests.unwrap_or_else(|| {
            format!(
                "Tests: none: {} names no test command, so the runs are compared without them",
                settings::FILE
            )
        }))?;
        // Every run is given the same memories, fixed now: the comparison is fair.
        let memories = self.opening_shown(screen, "Each run")?;
        screen.aside("Start this evaluation?")?;
        let each = targets.into_iter().zip(signed.iter().cloned());
        let each = each.map(|(target, by)| {
            let run = runs::Wanted::of(target, task.clone(), test.clone(), memories.clone());
            (run, by)
        });
        let wanted = Wanted {
            runs: each.collect(),
            task: task.clone(),
            test,
        };
        self.review_approval = Some(Approval::eval(signed.join(", "), task, wanted));
        Ok(())
    }

    /// The last request the person sent an agent in this chat.
    fn last_request(&self) -> Option<String> {
        self.record
            .entries
            .iter()
            .rev()
            .find_map(|entry| match entry {
                Entry::Developer { text, .. } => Some(text.clone()),
                _ => None,
            })
    }

    /// Starts the evaluation `wanted`, the person having said yes, once it
    /// is recorded: each of its runs from the same files, as they are now
    /// or as they were before the turn going began, and the tests on those.
    pub(super) fn start_eval(
        &mut self,
        screen: &mut Screen<'_, '_>,
        wanted: Wanted,
        in_turn: bool,
    ) -> Result<()> {
        let Some(record) = self.place.evaluations.clone() else {
            return screen.aside(UNRECORDED);
        };
        if self.place.runs.is_none() {
            return screen.aside(UNRECORDED);
        }
        if self.at_work() + wanted.runs.len() > AT_ONCE {
            return screen.aside(
                "(evaluation not started: more runs are at work than when it was shown; /runs \
                 lists them)",
            );
        }
        let Some(begins) = self.begins(screen, in_turn, "evaluation")? else {
            return Ok(());
        };
        let placed = match self.placed() {
            Ok(placed) => placed,
            Err(why) => {
                return screen.aside(&format!(
                    "(evaluation not started: {})",
                    printable_error(&why)
                ));
            }
        };
        // Each run takes the next number, failed or not.
        let first = self.runs.len() + 1;
        let ids: Vec<usize> = (first..first + wanted.runs.len()).collect();
        let chat = self.place.record.as_deref().and_then(Path::file_stem);
        let row = json!({
            "at": now(),
            "chat": chat.map(|chat| chat.to_string_lossy()),
            "task": wanted.task,
            "base": begins.0,
            "head": placed.head,
            "test": wanted.test,
            "runs": ids.iter().zip(&wanted.runs).map(|(id, (run, by))| {
                let mut row = run.row();
                if let Some(fields) = row.as_object_mut() {
                    fields.insert("run".to_owned(), json!(id));
                    fields.insert("by".to_owned(), json!(by));
                }
                row
            }).collect::<Vec<Value>>(),
        });
        let number = match Evaluations::at(record).add(self.place.cwd, None, row) {
            Ok(number) => number,
            Err(why) => {
                return screen.aside(&format!(
                    "(evaluation not started: its record could not be written: {})",
                    printable_error(&why)
                ));
            }
        };
        let row = json!({ "eval": number, "evalTask": wanted.task, "evalBase": begins.0,
            "evalRuns": ids });
        let row = changes::with(row, "evalTest", wanted.test.as_deref());
        if self.record.checkpoint(row).is_err() {
            self.evaluated(
                screen,
                number,
                json!({ "failed": "its start could not be saved" }),
            )?;
            return screen.aside("(evaluation did not start: its start could not be saved)");
        }
        screen.aside(&format!(
            "(evaluation #{number} · runs {} · compared once each has ended its turn{})",
            numbers(&ids),
            if wanted.test.is_some() {
                " and been tested"
            } else {
                ""
            }
        ))?;
        for ((run, _), id) in wanted.runs.into_iter().zip(&ids) {
            self.start_run_at(screen, run, &begins, &placed, Some(number))?;
            // One whose start could not be saved took no number: none after
            // it starts, as the record names them.
            if self.runs.len() < *id {
                break;
            }
        }
        let mut eval = Eval {
            number,
            task: wanted.task,
            test: wanted.test,
            runs: ids,
            before: None,
            testing: None,
            compared: false,
        };
        if let Some(test) = eval.test.clone() {
            match self.start_tests(&test, &begins.0) {
                Ok(tests) => eval.testing = Some(tests),
                Err(why) => {
                    screen.note(&format!(
                        "(evaluation #{number}: the tests could not start on the files it \
                         began from: {why})"
                    ))?;
                    self.before_tested(screen, &mut eval, Err(why))?;
                }
            }
        }
        self.evals.push(eval);
        self.compare_evals(screen)
    }

    /// Takes how the tests numbered `job` ended: an evaluation's on the
    /// files as it began, or a run's on its last files. Each evaluation
    /// that then waits on nothing more is compared.
    pub(super) fn tested(
        &mut self,
        screen: &mut Screen<'_, '_>,
        job: usize,
        ended: Result<Tests, String>,
    ) -> Result<()> {
        let theirs = |eval: &Eval| {
            eval.testing
                .as_ref()
                .is_some_and(|tests| tests.job() == job)
        };
        match self.evals.iter().position(theirs) {
            Some(index) => {
                let mut eval = self.evals.remove(index);
                // Its thread has sent its last: this does not wait on it.
                eval.testing = None;
                let said = match &ended {
                    Ok(tests) => format!(
                        "(evaluation #{}: the tests {} on the files it began from, in {})",
                        eval.number,
                        tests.ended,
                        spent(tests.took)
                    ),
                    Err(why) if why == testing::STOPPED => format!(
                        "(evaluation #{}: the tests on the files it began from were stopped)",
                        eval.number
                    ),
                    Err(why) => format!(
                        "(evaluation #{}: the tests did not run on the files it began from: \
                         {why})",
                        eval.number
                    ),
                };
                screen.note(&said)?;
                let kept = self.before_tested(screen, &mut eval, ended);
                self.evals.insert(index, eval);
                kept?;
            }
            None => {
                self.run_tested(screen, job, ended)?;
            }
        }
        self.compare_evals(screen)
    }

    /// Keeps, and records, how the tests went on the files `eval` began from.
    fn before_tested(
        &mut self,
        screen: &mut Screen<'_, '_>,
        eval: &mut Eval,
        ended: Result<Tests, String>,
    ) -> Result<()> {
        let row = runs::tests_row(&ended);
        self.record
            .write(json!({ "eval": eval.number, "evalBefore": row }));
        eval.before = Some(ended);
        self.evaluated(screen, eval.number, json!({ "before": row }))
    }

    /// Compares the runs of each evaluation that waits on nothing more and
    /// has not been compared as they stand.
    pub(super) fn compare_evals(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let ready: Vec<usize> = self
            .evals
            .iter()
            .filter(|eval| !eval.compared && self.settled(eval))
            .map(|eval| eval.number)
            .collect();
        for number in ready {
            if let Some(eval) = self.evals.iter_mut().find(|one| one.number == number) {
                eval.compared = true;
            }
            self.compare(screen, number, true)?;
        }
        Ok(())
    }

    /// Whether nothing of `eval` is at work: its tests, and each of its
    /// runs' agents and tests.
    fn settled(&self, eval: &Eval) -> bool {
        eval.testing.is_none()
            && eval
                .runs
                .iter()
                .all(|id| self.of_eval(eval.number, *id).is_none_or(|run| !run.busy()))
    }

    /// The run `id` of the evaluation `number`, where it started as one.
    fn of_eval(&self, number: usize, id: usize) -> Option<&Run> {
        self.a_run(id).filter(|run| run.eval() == Some(number))
    }

    /// Shows the evaluation `number` of this chat compared as it stands.
    fn show_eval(&mut self, screen: &mut Screen<'_, '_>, number: usize) -> Result<()> {
        if self.evals.iter().any(|eval| eval.number == number) {
            return self.compare(screen, number, false);
        }
        screen.aside(&format!(
            "(this chat holds no evaluation #{number}: telmoni eval list lists this folder's)"
        ))
    }

    /// Shows the runs of the evaluation `number` side by side, and with
    /// `record` writes what each measured to the folder's record.
    fn compare(&mut self, screen: &mut Screen<'_, '_>, number: usize, record: bool) -> Result<()> {
        // What a run changed is read from the chat's store.
        let readable = self.opened().is_ok();
        let Some(eval) = self.evals.iter().find(|one| one.number == number) else {
            return Ok(());
        };
        let mut shown = vec![format!(
            "Evaluation #{number} · {}",
            board::first_line(&eval.task)
        )];
        shown.push(match (&eval.test, &eval.before, &eval.testing) {
            (None, _, _) => format!("  tests: none ({} names no test command)", settings::FILE),
            (Some(_), _, Some(_)) => "  before it began: tests running".to_owned(),
            (Some(_), Some(before), None) => {
                format!("  before it began: {}", against(before, None))
            }
            (Some(_), None, None) => "  before it began: tests not run".to_owned(),
        });
        let mut measured = Vec::new();
        for id in &eval.runs {
            let Some(run) = self.of_eval(number, *id) else {
                shown.push(format!("  #{id} · did not start"));
                continue;
            };
            let run = run.measures();
            let changed = match (&run.result, readable) {
                (Some(result), true) => self
                    .store()
                    .and_then(|store| store.changes(&run.base, result))
                    .ok(),
                _ => None,
            };
            let (lines, row) = measured_run(*id, &run, eval, changed.as_deref());
            shown.extend(lines);
            measured.push(row);
        }
        shown.push(
            "(/diff <number> shows what a run changed; /keep <number> puts its changes here, \
             asking first; /discard <number> deletes its copy)"
                .to_owned(),
        );
        for line in &shown {
            screen.note(line)?;
        }
        if record {
            for row in measured {
                self.evaluated(screen, number, row)?;
            }
        }
        Ok(())
    }

    /// Records that the person kept run `id`'s work, where it is one of an
    /// evaluation's runs, and asks whether to discard the others.
    pub(super) fn eval_kept(&mut self, screen: &mut Screen<'_, '_>, id: usize) -> Result<()> {
        let Some(number) = self.a_run(id).and_then(Run::eval) else {
            return Ok(());
        };
        self.evaluated(screen, number, json!({ "kept": id }))?;
        let Some(eval) = self.evals.iter().find(|one| one.number == number) else {
            return Ok(());
        };
        let others: Vec<usize> = eval
            .runs
            .iter()
            .copied()
            .filter(|other| {
                *other != id && self.of_eval(number, *other).is_some_and(|run| !run.gone())
            })
            .collect();
        if others.is_empty() || self.pending.is_some() {
            return Ok(());
        }
        let (runs, copies) = match others.len() {
            1 => ("run", "its copy"),
            _ => ("runs", "their copies"),
        };
        screen.aside(&format!(
            "? Discard the other {runs} of evaluation #{number} ({})? yes deletes {copies}, \
             stopping any still at work; no leaves them",
            numbers(&others)
        ))?;
        self.pending = Some(Pending::now(Asked::Discard(others)));
        Ok(())
    }

    /// Records that the person kept none of an evaluation's runs, once run
    /// `id` is discarded and it was the last of them.
    pub(super) fn eval_discarded(&mut self, screen: &mut Screen<'_, '_>, id: usize) -> Result<()> {
        let Some(number) = self.a_run(id).and_then(Run::eval) else {
            return Ok(());
        };
        let Some(eval) = self.evals.iter().find(|one| one.number == number) else {
            return Ok(());
        };
        let gone = |one: &usize| self.of_eval(number, *one).is_none_or(Run::gone);
        let kept = |one: &usize| self.of_eval(number, *one).is_some_and(Run::kept);
        if !eval.runs.iter().all(gone) || eval.runs.iter().any(kept) {
            return Ok(());
        }
        self.evaluated(screen, number, json!({ "none": true }))?;
        screen.note(&format!(
            "(evaluation #{number}: none of its runs was kept, as its record now says)"
        ))
    }

    /// Adds `row` to what the folder's record holds of the evaluation
    /// `number`: what cannot be written is said.
    fn evaluated(&self, screen: &mut Screen<'_, '_>, number: usize, row: Value) -> Result<()> {
        let Some(record) = self.place.evaluations.clone() else {
            return Ok(());
        };
        match Evaluations::at(record).add(self.place.cwd, Some(number), row) {
            Ok(_) => Ok(()),
            Err(why) => screen.note(&format!(
                "(the record of evaluation #{number} could not be written: {})",
                printable_error(&why)
            )),
        }
    }

    /// Whether an evaluation's tests are at work, and the names of those
    /// that are, as a list says them.
    pub(super) fn evals_testing(&self) -> Vec<String> {
        let testing = self.evals.iter().filter(|eval| eval.testing());
        testing
            .map(|eval| format!("evaluation #{}'s tests", eval.number))
            .collect()
    }
}

/// What a comparison shows of run `id` of `eval`, its files having changed
/// as `changed` says where that is known, and what the record keeps of it.
fn measured_run(
    id: usize,
    run: &Measures,
    eval: &Eval,
    changed: Option<&[super::snapshots::Change]>,
) -> (Vec<String>, Value) {
    let state = match (run.discarded, run.kept, run.busy) {
        (true, _, _) => "discarded".to_owned(),
        (false, true, _) => format!("{}, kept", run.state),
        (false, false, true) => "working".to_owned(),
        (false, false, false) => run.state.clone(),
    };
    let tests = match (&eval.test, run.testing, &run.result, &run.tests) {
        (None, ..) => "no tests".to_owned(),
        (Some(_), true, ..) => "tests running".to_owned(),
        (Some(_), false, None, _) => "not tested: its files were not recorded".to_owned(),
        (Some(_), false, Some(_), Some(tests)) => against(tests, eval.before.as_ref()),
        (Some(_), false, Some(_), None) => "tests not run on its last files".to_owned(),
    };
    let lines_of = |pick: fn((u64, u64)) -> u64| {
        changed.map(|changed| {
            changed
                .iter()
                .filter_map(|one| one.lines)
                .map(pick)
                .sum::<u64>()
        })
    };
    let (added, removed) = (lines_of(|(came, _)| came), lines_of(|(_, left)| left));
    let size = match (&run.result, changed) {
        (None, _) => "its files were not recorded".to_owned(),
        (Some(_), None) => "what it changed could not be read".to_owned(),
        (Some(_), Some([])) => "changed no file".to_owned(),
        (Some(_), Some(changed)) => {
            let (added, removed) = (added.unwrap_or_default(), removed.unwrap_or_default());
            let binary = changed.iter().filter(|one| one.lines.is_none()).count();
            let mut size = format!(
                "changed {}, +{added} -{removed}",
                some(changed.len(), "file")
            );
            if binary > 0 {
                size.push_str(&format!(" ({binary} not text)"));
            }
            size
        }
    };
    let used = run
        .used
        .clone()
        .unwrap_or_else(|| "no use reported".to_owned());
    let lines = vec![
        format!("  #{id} · {} · {state}", run.by),
        format!(
            "    {tests} · {size} · worked {} · {used} · {}",
            spent(run.worked),
            some(run.requests, "permission request")
        ),
    ];
    let row = json!({
        "run": id,
        "by": run.by,
        "state": run.state,
        "tests": run.tests.as_ref().map(runs::tests_row),
        "files": changed.map(<[_]>::len),
        "added": added,
        "removed": removed,
        "worked": run.worked.as_secs(),
        "tokens": run.tokens,
        "requests": run.requests,
        "result": run.result,
    });
    (lines, row)
}

/// The record of this machine's evaluations, beside its chats: a JSON
/// object a line, each naming the evaluation it is of and the folder it
/// was held in. ⚠ It holds what the person asked: private to them, and
/// never sent anywhere.
pub struct Evaluations {
    ledger: Ledger,
}

/// One evaluation as a folder's record holds it, its lines in order: the
/// first says what it was, each later one what came of it.
#[derive(Debug)]
pub struct Held {
    pub number: usize,
    pub rows: Vec<Value>,
}

impl Evaluations {
    /// The record kept at `path`.
    pub fn at(path: PathBuf) -> Self {
        Self {
            ledger: Ledger::at(path, "evaluation"),
        }
    }

    /// Appends `row`, as of the evaluation `number` of the folder `cwd`;
    /// with no number, as the next one there, whose number is returned.
    fn add(&self, cwd: &Path, number: Option<usize>, row: Value) -> Result<usize> {
        self.ledger.add(cwd, number, row)
    }

    /// The evaluations held in the folder `cwd`, oldest first. A line that
    /// cannot be read is passed over.
    pub fn held(&self, cwd: &Path) -> Result<Vec<Held>> {
        let mut held: Vec<Held> = Vec::new();
        for (number, row) in self.ledger.rows(cwd)? {
            match held.iter_mut().find(|one| one.number == number) {
                Some(one) => one.rows.push(row),
                None if row.get("task").is_some() => held.push(Held {
                    number,
                    rows: vec![row],
                }),
                None => {}
            }
        }
        Ok(held)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn durations_read_in_their_two_largest_units() {
        assert_eq!(spent(Duration::from_secs(45)), "45s");
        assert_eq!(spent(Duration::from_secs(185)), "3m 05s");
        assert_eq!(spent(Duration::from_secs(3_725)), "1h 02m");
        assert_eq!(spent(Duration::ZERO), "0s");
    }

    #[test]
    fn a_runs_tests_are_said_beside_how_they_went_before() {
        let went = |passed| {
            Ok(Tests {
                passed,
                ended: match passed {
                    Some(true) => "passed".to_owned(),
                    Some(false) => "failed (exit 1)".to_owned(),
                    None => "did not finish within 10m 00s".to_owned(),
                },
                last: Vec::new(),
                took: Duration::from_secs(3),
            })
        };
        let (pass, fail) = (went(Some(true)), went(Some(false)));
        assert_eq!(
            against(&fail, Some(&pass)),
            "tests failed (exit 1), passing before (3s)"
        );
        assert_eq!(
            against(&fail, Some(&fail)),
            "tests failed (exit 1), as before (3s)"
        );
        assert_eq!(
            against(&pass, Some(&fail)),
            "tests passed, failing before (3s)"
        );
        assert_eq!(against(&pass, Some(&pass)), "tests passed (3s)");
        assert_eq!(against(&pass, None), "tests passed (3s)");
        assert_eq!(
            against(&went(None), Some(&pass)),
            "tests did not finish within 10m 00s (3s)"
        );
        assert_eq!(
            against(&Err("stopped".to_owned()), Some(&pass)),
            "tests not run (stopped)"
        );
        assert_eq!(numbers(&[3]), "#3");
        assert_eq!(numbers(&[3, 4]), "#3 and #4");
        assert_eq!(numbers(&[3, 4, 5]), "#3, #4 and #5");
    }

    /// Two folders' evaluations are numbered apart, a line cut short is
    /// ended before the next, and what cannot be read is passed over.
    #[test]
    fn the_record_numbers_each_folders_evaluations_and_survives_a_torn_line() {
        let dir = std::env::temp_dir().join(format!("telmoni-evals-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let record = Evaluations::at(dir.join("evaluations.jsonl"));
        let (one, two) = (Path::new("/work/one"), Path::new("/work/two"));
        assert_eq!(record.add(one, None, json!({ "task": "a" })).unwrap(), 1);
        assert_eq!(record.add(two, None, json!({ "task": "b" })).unwrap(), 1);
        assert_eq!(record.add(one, None, json!({ "task": "c" })).unwrap(), 2);
        assert_eq!(record.add(one, Some(1), json!({ "kept": 3 })).unwrap(), 1);
        // A crash in the middle of a line, and a line that is not an object.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(dir.join("evaluations.jsonl"))
            .unwrap();
        file.write_all(b"[1]\n{\"evaluation\": 2, \"cwd\": \"/work/o")
            .unwrap();
        assert_eq!(
            record.add(one, Some(2), json!({ "none": true })).unwrap(),
            2
        );
        let held = record.held(one).unwrap();
        let rows: Vec<(usize, Vec<Value>)> = held
            .into_iter()
            .map(|held| (held.number, held.rows))
            .collect();
        let at = |task: &str| json!({ "task": task, "evaluation": 1, "cwd": "/work/one" });
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, 1);
        assert_eq!(
            rows[0].1,
            [
                at("a"),
                json!({ "kept": 3, "evaluation": 1, "cwd": "/work/one" })
            ]
        );
        assert_eq!(rows[1].0, 2);
        assert_eq!(
            rows[1].1,
            [
                json!({ "task": "c", "evaluation": 2, "cwd": "/work/one" }),
                json!({ "none": true, "evaluation": 2, "cwd": "/work/one" })
            ]
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.join("evaluations.jsonl"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(record.held(two).unwrap().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A reopened chat's evaluations are as its record left them, compared
    /// already; tests the chat ended before are said so, and rows of
    /// nothing it knows are passed over.
    #[test]
    fn a_reopened_chats_evaluations_are_as_its_record_left_them() {
        let rows = [
            json!({ "role": "user", "text": "make it" }),
            json!({ "eval": 2, "evalTask": "make it\n\u{1b}[2Jwell", "evalBase": "b",
                "evalRuns": [3, 4], "evalTest": "make test" }),
            json!({ "eval": 2, "evalBefore": { "passed": false, "ended": "failed (exit 2)",
                "took": 7 } }),
            json!({ "eval": 3, "evalTask": "again", "evalBase": "b", "evalRuns": [5],
                "evalTest": "make test" }),
            json!({ "eval": 4, "evalTask": "untested", "evalBase": "b",
                "evalRuns": [6, "7", -1] }),
            json!({ "eval": 9, "evalBefore": { "passed": true, "ended": "passed", "took": 1 } }),
            json!({ "eval": "5", "evalTask": "not of a number" }),
        ];
        let all = restore(&rows);
        let held: Vec<_> = all
            .iter()
            .map(|eval| {
                let before = eval.before.as_ref().map(|before| against(before, None));
                (
                    eval.number,
                    eval.task.as_str(),
                    eval.test.as_deref(),
                    &eval.runs[..],
                    before,
                )
            })
            .collect();
        assert_eq!(
            held,
            [
                (
                    2,
                    "make it\n[2Jwell",
                    Some("make test"),
                    &[3, 4][..],
                    Some("tests failed (exit 2) (7s)".to_owned())
                ),
                (
                    3,
                    "again",
                    Some("make test"),
                    &[5][..],
                    Some("tests not run (the chat ended before they did)".to_owned())
                ),
                (4, "untested", None, &[6][..], None),
            ]
        );
        assert!(all.iter().all(|eval| eval.compared && !eval.testing()));
    }
}
