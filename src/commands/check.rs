//! `telmoni check`: one of the person's agents checks what the working
//! files hold against the last commit, in a copy of them, and
//! what it finds is printed for the person. ⚠ A check that did not run to
//! its end is never said to have found nothing.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use clap::Args;

use crate::agents::{Roots, scan};
use crate::chat::check::{FINDINGS, Outside, findings, quoted_line, unfinished};
use crate::chat::memories::{Block, opening_at};
use crate::chat::reviews::{REACH, Update, Worker};
use crate::chat::{Event, TOO_SOON, YES_OR_NO, lines, named_among, short, some, yes_or_no};
use crate::commands::agent::ADD_ONE;
use crate::commands::chat::{SETTLE, no_longer_found, reviewer};
use crate::config::Config;
use crate::transport::printable;

/// Arguments for `telmoni check`.
#[derive(Debug, Args, Default)]
pub struct CheckArgs {
    /// The agent that checks; needed when you have added more than one.
    #[arg(long = "with", value_name = "ID")]
    pub with: Option<String>,
}

/// How a check ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing differs, or the checker found nothing to report.
    Clean,
    /// The checker reported findings.
    Findings,
    /// It did not run to its end: nothing is known of the change.
    NotChecked,
}

impl Outcome {
    /// The command's exit status for it. ⚠ None that another end of the
    /// CLI has: 1 is any other failure, 2 a command line that was not
    /// understood, and 4 no session to act with.
    pub fn status(self) -> i32 {
        match self {
            Self::Clean => 0,
            Self::Findings => 3,
            Self::NotChecked => 5,
        }
    }
}

/// What `main` hands a check from the edge: the folder it runs in, this
/// binary for the process that watches the checker, the events' two ends,
/// whether a person is at the terminal, what Git needs of the environment
/// to honour the person's ignore rules, and the file memories are kept in.
#[derive(Debug)]
pub struct Edge<'a> {
    pub cwd: &'a Path,
    pub binary: Option<&'a Path>,
    pub sender: Sender<Event>,
    pub events: Receiver<Event>,
    pub at_terminal: bool,
    pub git_environment: Vec<(&'static str, OsString)>,
    pub memories: Option<PathBuf>,
}

/// Where a check is held, and what it is held with.
pub struct Place<'a> {
    /// The folder whose files are checked.
    pub cwd: &'a Path,
    /// The agent that checks, by its id.
    pub agent: &'a str,
    pub events: &'a Receiver<Event>,
    pub git_environment: &'a [(&'static str, OsString)],
    /// Whether a person is there to say yes.
    pub at_terminal: bool,
    /// How long the question is shown before a line can answer it.
    pub settle: Duration,
    /// Starts the checker on what it is sent, its updates those of the
    /// review [`LOOK`].
    pub start: &'a dyn Fn(String) -> Worker,
    /// The file this machine's memories are kept in: the checker's session
    /// opens with this folder's.
    pub memories: Option<&'a Path>,
}

/// The number a check's one look sends its updates under.
pub const LOOK: usize = 1;

/// Why a check ends when nothing can send it events any more.
const INPUT_LOST: &str = "the check's input was lost";

/// Executes `telmoni check`: has the agent named, or the one added, check
/// the working files against the last commit, once the person has seen
/// what it would be sent and said yes.
pub fn execute(args: CheckArgs, roots: &Roots, config: &Config, edge: Edge<'_>) -> Result<Outcome> {
    let id = chosen(&config.agents, args.with.as_deref())?;
    let all = scan(roots, &config.agent_commands);
    let Some(found) = all.iter().find(|agent| agent.id == id) else {
        return Err(no_longer_found(id));
    };
    let sender = edge.sender;
    let start = |brief: String| {
        reviewer(
            found,
            (edge.cwd, edge.binary),
            &edge.git_environment,
            LOOK,
            brief,
            sender.clone(),
        )
    };
    run(
        Place {
            cwd: edge.cwd,
            agent: id,
            events: &edge.events,
            git_environment: &edge.git_environment,
            at_terminal: edge.at_terminal,
            settle: SETTLE,
            start: &start,
            memories: edge.memories.as_deref(),
        },
        &mut std::io::stdout().lock(),
        &mut std::io::stderr(),
    )
}

/// The agent among those `added` that checks: the one `named`, or the only
/// one there is.
fn chosen<'a>(added: &'a [String], named: Option<&str>) -> Result<&'a str> {
    let ids: Vec<&str> = added.iter().map(String::as_str).collect();
    match (named, ids.as_slice()) {
        (Some(name), _) => named_among(&ids, name).ok_or_else(|| {
            anyhow!(
                "`{}` names no one agent you added: telmoni agent list shows them",
                printable(name)
            )
        }),
        (None, [one]) => Ok(one),
        (None, []) => bail!("no agent to check with: {ADD_ONE}"),
        (None, several) => {
            let names: Vec<String> = several.iter().map(|id| printable(short(id))).collect();
            bail!(
                "name the agent that checks, as telmoni check --with <ID>: {}",
                names.join(", ")
            )
        }
    }
}

/// Holds one check: shows on `hint` what the checker would be sent, starts
/// it on a yes, and writes what it answers and found to `out`.
pub fn run(place: Place<'_>, out: &mut dyn Write, hint: &mut dyn Write) -> Result<Outcome> {
    let agent = printable(place.agent);
    let seen = Outside::look(place.cwd, place.git_environment)
        .map_err(|why| anyhow!("the files here could not be read for a check: {why:#}"))?;
    if seen.files() == 0 {
        put(
            out,
            "Nothing to check: the files here are as the last commit has them",
        )?;
        return Ok(Outcome::Clean);
    }
    if !place.at_terminal {
        put(
            hint,
            "(not checked: a check starts on a yes at a terminal, where what the agent \
             would be sent is shown first)",
        )?;
        return Ok(Outcome::NotChecked);
    }
    // The session opens with this folder's memories: shown as they go.
    let opening = match opening_at(place.memories, place.cwd) {
        Ok(opening) => opening,
        Err(unread) => {
            put(hint, &unread)?;
            None
        }
    };
    let sent = Block::before(opening.as_ref(), seen.brief()?);
    show(hint, &agent, &sent)?;
    if !agreed(&place, hint)? {
        return declined(hint);
    }
    // ⚠ Its checker reads a copy of the files as they are when it starts.
    if !seen.unchanged()? {
        put(
            hint,
            "(the check did not start: the files changed after you were shown what would \
             be sent; telmoni check shows them as they are now)",
        )?;
        return Ok(Outcome::NotChecked);
    }
    let looked = look(&place, hint, agent, sent)?;
    report(out, &seen, &looked)
}

/// Shows what `agent` would be sent, and asks whether to start.
fn show(hint: &mut dyn Write, agent: &str, sent: &str) -> Result<()> {
    put(
        hint,
        &format!(
            "Check with {agent}\nThe checker {REACH} It is sent what follows, and nothing \
             else:"
        ),
    )?;
    for line in sent.lines() {
        put(hint, &quoted_line(line))?;
    }
    put(
        hint,
        &format!(
            "? Start this check? yes starts it: what {agent} finds is printed here, for \
             you; no starts nothing"
        ),
    )
}

/// Whether the person says yes to the check just shown.
fn agreed(place: &Place<'_>, hint: &mut dyn Write) -> Result<bool> {
    let shown = Instant::now();
    loop {
        match next(place)? {
            Event::Line(_) if shown.elapsed() < place.settle => put(hint, TOO_SOON)?,
            Event::Line(line) => match yes_or_no(&line) {
                Some(answer) => return Ok(answer),
                None => put(hint, YES_OR_NO)?,
            },
            Event::InputClosed | Event::InputError(_) | Event::Interrupt => {
                return Ok(false);
            }
            Event::Agent(..)
            | Event::Editor(_)
            | Event::EditorClosed
            | Event::EditorPermission(..)
            | Event::Review(..)
            | Event::Run(..)
            | Event::Tested(..)
            | Event::Edited(..)
            | Event::Board(..) => {}
        }
    }
}

fn next(place: &Place<'_>) -> Result<Event> {
    place.events.recv().map_err(|_| anyhow!(INPUT_LOST))
}

/// What a checker's look came to.
struct Looked {
    /// The checker, and its model once it says it.
    by: String,
    answer: String,
    state: String,
    stopped: bool,
}

/// Starts the checker on `sent` and waits for its look to end.
fn look(place: &Place<'_>, hint: &mut dyn Write, agent: String, sent: String) -> Result<Looked> {
    put(hint, &format!("(check · {agent} · starting)"))?;
    let worker = (place.start)(sent);
    let mut by = agent;
    let mut answer = String::new();
    let mut stopped = false;
    let state = loop {
        match next(place)? {
            Event::Review(LOOK, Update::Working(model)) => {
                by = format!("{by} · {model}");
                put(hint, &format!("(check · {by} · working)"))?;
            }
            Event::Review(LOOK, Update::Text(text)) => answer.push_str(&text),
            Event::Review(LOOK, Update::Revised(text)) => answer = text,
            Event::Review(LOOK, Update::End(state)) => break state,
            // Its end follows, and is waited for: a second one adds nothing.
            Event::Interrupt if !stopped => {
                stopped = true;
                worker.stop();
                put(hint, "(stopping the check)")?;
            }
            Event::Interrupt
            | Event::Editor(_)
            | Event::EditorClosed
            | Event::EditorPermission(..)
            | Event::Review(..)
            | Event::Run(..)
            | Event::Tested(..)
            | Event::Agent(..)
            | Event::Line(_)
            | Event::Edited(..)
            | Event::Board(..)
            | Event::InputError(_)
            | Event::InputClosed => {}
        }
    };
    drop(worker);
    Ok(Looked {
        by,
        answer,
        state,
        stopped,
    })
}

/// Writes what the checker answered and found, and how the check went.
fn report(out: &mut dyn Write, seen: &Outside, looked: &Looked) -> Result<Outcome> {
    let Looked {
        by,
        answer,
        state,
        stopped,
    } = looked;
    put(out, &format!("[{by} · check · {state}]"))?;
    for line in lines(answer.trim_end()).lines() {
        put(out, &format!("  | {line}"))?;
    }
    if let Some(how) = unfinished(state, *stopped) {
        put(
            out,
            &format!("Check by {by}: the change was not checked: its review {how}"),
        )?;
        return Ok(Outcome::NotChecked);
    }
    let Some(found) = findings(answer) else {
        put(
            out,
            &format!(
                "Check by {by}: the change was not checked: its answer gave no verdict this \
                 command can read"
            ),
        )?;
        return Ok(Outcome::NotChecked);
    };
    // ⚠ What it found is of the files as they were when it began, and no later.
    let since = match seen.unchanged() {
        Ok(true) => "",
        Ok(false) => "; files here have changed since it began",
        Err(_) => "; whether files here have changed since it began could not be read",
    };
    let files = some(seen.files(), "file");
    if found.is_empty() {
        put(
            out,
            &format!(
                "Check by {by}: it found nothing to report in what differs from the last \
                 commit ({files}){since}"
            ),
        )?;
        return Ok(Outcome::Clean);
    }
    for (number, finding) in found.iter().take(FINDINGS) {
        if let Some((file, at, around)) = seen.around(finding) {
            put(
                out,
                &format!("Finding {number}: {file}, around line {at}, as the checker read it:"),
            )?;
            for line in around {
                put(out, &format!("  | {line}"))?;
            }
        }
    }
    if found.len() > FINDINGS {
        put(
            out,
            &format!("(the places of its first {FINDINGS} findings are shown, and no more)"),
        )?;
    }
    put(
        out,
        &format!(
            "Check by {by}: {} in what differs from the last commit ({files}){since}",
            some(found.len(), "finding")
        ),
    )?;
    Ok(Outcome::Findings)
}

/// Ends a check the person did not say yes to.
fn declined(hint: &mut dyn Write) -> Result<Outcome> {
    put(hint, "(check declined: nothing was sent)")?;
    Ok(Outcome::NotChecked)
}

/// A line to `to`. A reader that has gone, as `head` does, is no failure:
/// the status still says how the check ended. Any other is one, since a
/// script would read what was written.
fn put(to: &mut dyn Write, line: &str) -> Result<()> {
    match writeln!(to, "{line}").and_then(|()| to.flush()) {
        Err(why) if why.kind() != std::io::ErrorKind::BrokenPipe => {
            let said = format!("writing the output failed: {why}");
            Err(anyhow::Error::new(why).context(said))
        }
        _ => Ok(()),
    }
}
