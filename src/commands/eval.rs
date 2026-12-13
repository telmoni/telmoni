//! `telmoni eval`: one task given to several agents or models, each in a
//! run of its own, and compared, in a chat begun for it; and the record of
//! this folder's evaluations.

use std::path::Path;

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use serde_json::Value;

use crate::chat::evals::{Evaluations, Held, tests_said};
use crate::chat::now;
use crate::chat::record::{RUNS, chat_file, recorded_here};
use crate::output::{ago, clipped, one_line, printable};
use crate::text;

/// Arguments for `telmoni eval`.
#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct EvalArgs {
    #[command(subcommand)]
    pub cmd: Option<EvalCmd>,
    /// The task each is given.
    pub task: Option<String>,
    /// The agents or models to try, between commas, as /model names them.
    #[arg(long, value_name = "NAMES")]
    pub models: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum EvalCmd {
    /// List the evaluations held in this folder, newest first.
    List,
    /// Show one: its task, how each of its runs measured, and what was kept.
    Show {
        /// The evaluation, by its number in this folder's list.
        evaluation: usize,
    },
}

/// The line a chat begins with for `telmoni eval "<task>" --models a,b`:
/// the evaluation asked for, shown for a yes as `/eval` shows it.
pub fn asked(task: Option<&str>, models: Option<&str>) -> Result<String> {
    let task = task.map_or_default(str::trim);
    let models = models.map_or_default(str::trim);
    if task.is_empty() || models.is_empty() {
        bail!(
            "name the task and the agents or models to try: telmoni eval \"<task>\" --models a,b"
        );
    }
    if models.contains(|c: char| c.is_whitespace() || c == '=') {
        bail!("--models takes agents or models between commas, with no spaces: --models a,b");
    }
    Ok(format!("/eval {models} = {task}"))
}

/// Executes `telmoni eval list`: this folder's evaluations, newest first.
pub fn list(record: &Path, cwd: &Path) -> Result<()> {
    let held = Evaluations::at(record.to_owned()).held(cwd)?;
    if held.is_empty() {
        say!(
            "No evaluations held in this folder yet: telmoni eval \"<task>\" --models a,b starts one"
        );
        return Ok(());
    }
    say!("Evaluations held in this folder, newest first");
    let at = now();
    for one in held.iter().rev() {
        let start = first(one);
        let when = begun(start, at);
        let task = start.and_then(|row| text(row, "task"));
        say!(
            "  #{}  {when}  {}  {}",
            one.number,
            choice(one),
            clipped(&one_line(task.unwrap_or_default()))
        );
    }
    say!("telmoni eval show <NUMBER> shows one");
    Ok(())
}

/// Executes `telmoni eval show <n>`: the evaluation `number` of this
/// folder, from its record, and where each run's copy is kept still, in
/// the folder of chats `chats`.
pub fn show(record: &Path, chats: &Path, cwd: &Path, number: usize) -> Result<()> {
    let held = Evaluations::at(record.to_owned()).held(cwd)?;
    let Some((one, start)) = held
        .iter()
        .find(|one| one.number == number)
        .and_then(|one| Some((one, first(one)?)))
    else {
        bail!("this folder holds no evaluation #{number}: telmoni eval list lists them");
    };
    let field = |key| text(start, key).map(printable);
    let when = begun(Some(start), now());
    say!("Evaluation #{number}, {when}");
    say!("Task:");
    let task = text(start, "task").unwrap_or_default();
    for line in task.lines() {
        say!("{}", crate::chat::check::quoted_line(line));
    }
    let copies = if let Some(chat) = text(start, "chat")
        && let Ok(path) = chat_file(chats, chat)
    {
        if !path.is_file() {
            say!("Chat: {chat}, since forgotten");
            None
        } else if recorded_here(&path, cwd) {
            say!("Chat: {chat} (telmoni resume {chat} reopens it)");
            Some(path.with_extension(RUNS))
        } else {
            None
        }
    } else {
        None
    };
    match field("test") {
        Some(test) => say!("Tests: {test}"),
        None => say!("Tests: none named"),
    }
    let before = last_of(one, "before");
    if let Some(before) = before {
        let said = tests_said(before, None);
        say!(
            "  before it began: {}",
            said.unwrap_or_else(|| "tests ended".to_owned())
        );
    }
    let runs = start.get("runs").and_then(Value::as_array);
    for run in runs.into_iter().flatten() {
        let Some(id) = run.get("run").and_then(Value::as_u64) else {
            continue;
        };
        let by = text(run, "by").map(printable);
        let measured = one
            .rows
            .iter()
            .rev()
            .find(|row| row.get("run").and_then(Value::as_u64) == Some(id));
        let Some(measured) = measured else {
            say!("  #{id} · {} · not compared yet", by.unwrap_or_default());
            continue;
        };
        let state = text(measured, "state").map(printable);
        say!(
            "  #{id} · {} · {}",
            by.unwrap_or_default(),
            state.unwrap_or_default()
        );
        say!("    {}", measures(measured, before));
        if copies
            .as_ref()
            .is_some_and(|dir| dir.join(id.to_string()).is_dir())
        {
            say!(
                "    its copy is kept: /diff {id} in that chat shows it, /discard {id} deletes it"
            );
        }
    }
    say!("Choice: {}", choice(one));
    Ok(())
}

/// The line an evaluation's record begins with.
fn first(held: &Held) -> Option<&Value> {
    held.rows.first()
}

/// How long before `now` the evaluation that `start` begins was begun.
fn begun(start: Option<&Value>, now: u64) -> String {
    start.and_then(|row| row.get("at")?.as_u64()).map_or_else(
        || "when unknown".to_owned(),
        |at| ago(now.saturating_sub(at)),
    )
}

/// The last line of `held` that says `key`, what that says.
fn last_of<'a>(held: &'a Held, key: &str) -> Option<&'a Value> {
    held.rows.iter().rev().find_map(|row| row.get(key))
}

/// What the person chose of an evaluation, as its record says.
fn choice(held: &Held) -> String {
    let named = |id: u64| {
        let runs = first(held).and_then(|row| row.get("runs")?.as_array());
        let run = runs
            .into_iter()
            .flatten()
            .find(|run| run.get("run").and_then(Value::as_u64) == Some(id));
        let by = run.and_then(|run| text(run, "by")).map(printable);
        match by {
            Some(by) => format!("#{id} ({by})"),
            None => format!("#{id}"),
        }
    };
    let kept: Vec<String> = held
        .rows
        .iter()
        .filter_map(|row| row.get("kept")?.as_u64())
        .map(named)
        .collect();
    if !kept.is_empty() {
        return format!("kept {}", kept.join(" and "));
    }
    if held.rows.iter().any(|row| row.get("none").is_some()) {
        return "none kept".to_owned();
    }
    match last_of(held, "failed").and_then(Value::as_str) {
        Some(why) => format!("not started: {}", printable(why)),
        None => "undecided".to_owned(),
    }
}

/// What a run measured, as a record's line says it, in a line: its tests
/// beside how they went before it began, as `before` says.
fn measures(row: &Value, before: Option<&Value>) -> String {
    let number = |key| row.get(key).and_then(Value::as_u64);
    let tests = row.get("tests").and_then(|tests| tests_said(tests, before));
    let tests = tests.unwrap_or_else(|| "not tested".to_owned());
    let size = match (number("files"), number("added"), number("removed")) {
        (Some(0), ..) => "changed no file".to_owned(),
        (Some(files), Some(added), Some(removed)) => format!(
            "changed {}, +{added} -{removed}",
            crate::chat::some(usize::try_from(files).unwrap_or(usize::MAX), "file")
        ),
        _ => "what it changed was not read".to_owned(),
    };
    let worked = crate::chat::evals::spent(std::time::Duration::from_secs(
        number("worked").unwrap_or(0),
    ));
    let used = match number("tokens") {
        Some(tokens) => format!("{} tokens", crate::chat::count(tokens)),
        None => "no use reported".to_owned(),
    };
    let requests = usize::try_from(number("requests").unwrap_or(0)).unwrap_or(usize::MAX);
    format!(
        "{tests} · {size} · worked {worked} · {used} · {}",
        crate::chat::some(requests, "permission request")
    )
}
