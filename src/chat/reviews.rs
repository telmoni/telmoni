//! A reviewer has a private protocol channel so its requests cannot reach the writer.
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::acp::{self, Agent, Answer, Incoming, models, protocol, text};
use crate::transport::printable;

use super::testing::{STOPPED, STOPPING};
use super::{Event, START_LIMIT, lines};

/// Updates from an approved reviewer.
#[derive(Debug)]
pub enum Update {
    Working(String),
    Text(String),
    Revised(String),
    /// The plan its agent reported, as the protocol has it.
    Plan(protocol::Plan),
    /// What the reviewer said its answer used.
    Used(protocol::Usage),
    End(String),
}

/// Control of one review, independent of the foreground session.
pub struct Worker {
    cancelled: Arc<AtomicBool>,
    inbox: Sender<Option<Incoming>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(
        id: usize,
        question: String,
        events: Sender<Event>,
        launch: impl FnOnce(
            &AtomicBool,
            Box<dyn Fn(Incoming) + Send + Sync>,
        ) -> Result<(Agent, std::path::PathBuf)>
        + Send
        + 'static,
    ) -> Self {
        let (inbox, received) = mpsc::channel();
        let messages = inbox.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&cancelled);
        let thread = std::thread::spawn(move || {
            let update = |what| events.send(Event::Review(id, what)).is_ok();
            let result = (|| {
                let (mut agent, work) = launch(
                    &stopped,
                    Box::new(move |message| {
                        let _ = messages.send(Some(message));
                    }),
                )?;
                if stopped.load(Ordering::Acquire) {
                    return Ok(STOPPED.to_owned());
                }
                acp::started(request(&mut agent, &received, acp::initialize())?)?;
                let opened = acp::opened(request(&mut agent, &received, acp::new_session(&work))?)?;
                let session = opened.session_id.to_string();
                let signed = opened
                    .config_options
                    .as_deref()
                    .and_then(models)
                    .map_or_else(
                        || "model unreported".to_owned(),
                        |(_, offer)| printable(offer.current_name()),
                    );
                if stopped.load(Ordering::Acquire) || !update(Update::Working(signed)) {
                    return Ok(STOPPED.to_owned());
                }
                let prompt = asked(
                    &mut agent,
                    acp::prompt(&session, [question.as_str()]),
                    DISCONNECTED,
                )?;
                let mut mid_line = false;
                while let Ok(Some(message)) = received.recv() {
                    match message {
                        Incoming::Expired(id) if id == prompt => {
                            bail!("{}", acp::RpcError::stalled().message)
                        }
                        Incoming::Response { id, result } if id == prompt => {
                            let Ok(answer) = acp::turn(result) else {
                                bail!("reviewer refused the prompt");
                            };
                            if let Some(usage) = answer.usage.clone() {
                                update(Update::Used(usage));
                            }
                            return Ok(ended(&answer));
                        }
                        Incoming::Revised(chunks) => {
                            let text = super::screen::revised_text(&chunks);
                            mid_line = !text.is_empty() && !text.ends_with('\n');
                            if !update(Update::Revised(text)) {
                                break;
                            }
                        }
                        Incoming::Update(said) => match *said {
                            protocol::SessionUpdate::AgentMessageChunk(chunk) => {
                                let protocol::ContentBlock::Text(part) = chunk.content else {
                                    continue;
                                };
                                if !part.text.is_empty() {
                                    mid_line = !part.text.ends_with('\n');
                                }
                                if !update(Update::Text(part.text)) {
                                    break;
                                }
                            }
                            // Text either side of a tool is two things said: a
                            // finding or a verdict after one starts its own line.
                            protocol::SessionUpdate::ToolCall(_)
                            | protocol::SessionUpdate::ToolCallUpdate(_)
                                if mid_line =>
                            {
                                mid_line = false;
                                if !update(Update::Text("\n".to_owned())) {
                                    break;
                                }
                            }
                            // The board shows the plan it reports.
                            protocol::SessionUpdate::Plan(plan) => {
                                if !update(Update::Plan(plan)) {
                                    break;
                                }
                            }
                            _ => {}
                        },
                        other => refuse(&mut agent, other, DISCONNECTED)?,
                    }
                }
                Ok(STOPPED.to_owned())
            })();
            let state = result.unwrap_or_else(|e: anyhow::Error| {
                failed(&format!("{e:#}"), stopped.load(Ordering::Acquire))
            });
            update(Update::End(state));
        });
        Self {
            cancelled,
            inbox,
            thread: Some(thread),
        }
    }

    /// Tells it to stop: its end follows as an update, like any other.
    pub(crate) fn stop(&self) {
        self.cancelled.store(true, Ordering::Release);
        let _ = self.inbox.send(None);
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

/// Why a review ends whose reviewer has gone.
const DISCONNECTED: &str = "reviewer disconnected";

/// How a review or a run stands whose agent ended its turn.
pub(crate) const FINISHED: &str = "finished";

/// How a review or a run stands that its agent's `answer` ended.
pub(super) fn ended(answer: &protocol::PromptResponse) -> String {
    match answer.stop_reason {
        protocol::StopReason::EndTurn => FINISHED.to_owned(),
        other => acp::stopped(other).to_owned(),
    }
}

/// How a review or a run stands that `why` ended: stopped, where it was
/// told to stop.
pub(super) fn failed(why: &str, stopped: bool) -> String {
    if stopped {
        STOPPED.to_owned()
    } else {
        format!("failed ({})", printable(why))
    }
}

/// Sends a reviewer's or a run's agent a request and returns the id its
/// response will carry. One that takes none has `gone`, as one whose output
/// ends.
pub(super) fn asked(
    agent: &mut Agent,
    asking: protocol::ClientRequest,
    gone: &'static str,
) -> Result<u64> {
    let sent = agent.request(asking);
    sent.map_err(|_| anyhow::anyhow!(gone))
}

fn request(
    agent: &mut Agent,
    events: &Receiver<Option<Incoming>>,
    asking: protocol::ClientRequest,
) -> Result<Answer> {
    let method = asking.method().to_owned();
    let id = asked(agent, asking, DISCONNECTED)?;
    let until = Instant::now() + START_LIMIT;
    while let Some(message) = events
        .recv_timeout(until.saturating_duration_since(Instant::now()))
        .context("reviewer did not finish starting")?
    {
        match message {
            Incoming::Response { id: got, result } if got == id => {
                return result.map_err(|_| anyhow::anyhow!("reviewer refused {method}"));
            }
            other => refuse(agent, other, DISCONNECTED)?,
        }
        if Instant::now() >= until {
            bail!("reviewer did not finish starting");
        }
    }
    bail!(STOPPED)
}

/// Answers what a reviewer's or a run's agent sends while nothing of it is
/// awaited: a permission request is cancelled, and any other request
/// refused. One whose output ends has `gone`.
pub(super) fn refuse(agent: &mut Agent, message: Incoming, gone: &'static str) -> Result<()> {
    match message {
        Incoming::Closed => bail!(gone),
        Incoming::Permission { id, .. } => agent.respond(&id, acp::cancelled()),
        _ => Ok(()),
    }
}

use super::check::Opening;
use super::memories::Block;
use super::{
    Asked, Beside, Chat, Entry, Role, Screen, Turn, Use, board, changes, chat_command, evals,
    named_among, runs,
};

/// What a reviewer can reach, as the person is told before one starts.
pub(crate) const REACH: &str = "works in a copy of the tracked and unignored files in this folder, \
    uncommitted changes included. Links, .env-prefixed files, credentials.json, scratch and \
    target are left out of it. It is not closed off: it runs as you run it, signed in as you \
    are, and can reach what you can.";

/// What a name that is no one added agent's is told.
pub(super) const NO_SUCH_AGENT: &str = "(no unique added agent by that name; use its full id)";

pub(super) struct Approval {
    pub(super) shown: Instant,
    agent: String,
    task: String,
    /// What a check would begin with, when the review is one's first look.
    check: Option<Opening>,
    /// The run it is for, when it is for no review.
    run: Option<runs::Wanted>,
    /// The evaluation it is for, when it is for no review or run.
    eval: Option<evals::Wanted>,
    /// The memories a review's or a check's session opens with, as shown.
    memories: Option<Block>,
}

impl Approval {
    /// One asked of the person now, for a review by `agent` called `task`,
    /// whose session opens with `memories`.
    pub(super) fn asked(
        agent: String,
        task: String,
        check: Option<Opening>,
        memories: Option<Block>,
    ) -> Self {
        Self {
            shown: Instant::now(),
            agent,
            task,
            check,
            run: None,
            eval: None,
            memories,
        }
    }

    /// One asked of the person now, for the run `wanted`: by `agent`, as a
    /// list names it, on `task`.
    pub(super) fn run(agent: String, task: String, wanted: runs::Wanted) -> Self {
        Self {
            shown: Instant::now(),
            agent,
            task,
            check: None,
            run: Some(wanted),
            eval: None,
            memories: None,
        }
    }

    /// One asked of the person now, for the evaluation `wanted`: by the
    /// agents or models `agents`, as a list names them, on `task`.
    pub(super) fn eval(agents: String, task: String, wanted: evals::Wanted) -> Self {
        Self {
            shown: Instant::now(),
            agent: agents,
            task,
            check: None,
            run: None,
            eval: Some(wanted),
            memories: None,
        }
    }

    /// What it is for, in a word, and the command that asks for it.
    fn kind(&self) -> (&'static str, &'static str) {
        match (&self.eval, &self.run) {
            (Some(_), _) => ("evaluation", "/eval"),
            (None, Some(_)) => ("run", "/run"),
            (None, None) if self.check.is_some() => ("check", "/check"),
            (None, None) => ("review", "/ask"),
        }
    }

    /// What is said when a permission request of `whose` takes its place:
    /// one question is shown at a time.
    pub(super) fn cancelled_for(&self, whose: &str) -> String {
        let (what, command) = self.kind();
        let again = match what {
            "review" => "review",
            _ => "start it",
        };
        format!(
            "({what} preview cancelled for {whose} permission request; use {command} again to \
             {again})"
        )
    }
}

#[derive(Default)]
pub(super) struct Run {
    worker: Option<Worker>,
    agent: String,
    model: Option<String>,
    task: String,
    state: String,
    answer: String,
    /// Its plan, as its agent last reported it.
    plan: Vec<board::Step>,
    /// What it said its answer used, until that is counted.
    used: Option<protocol::Usage>,
    /// What it said it used, counted for this review alone.
    spent: Use,
}

impl Run {
    /// Takes in a line of a reopened chat's record: what it says of a
    /// review is kept among `all`, which each review and run has a number
    /// in.
    pub(super) fn heed(all: &mut Vec<Beside>, row: &Value) {
        let Some(index) = super::number_at(row, "reviewRun").and_then(|n| n.checked_sub(1)) else {
            return;
        };
        if index == all.len()
            && let (Some(agent), Some(task)) = (text(row, "reviewAgent"), text(row, "reviewTask"))
        {
            all.push(Beside::Review(Box::new(Self {
                agent: printable(agent),
                task: lines(task),
                state: "interrupted; result unknown".to_owned(),
                ..Self::default()
            })));
        }
        if let Some(Beside::Review(run)) = all.get_mut(index) {
            if let Some(model) = text(row, "reviewModel") {
                run.model = Some(printable(model));
            }
            if let Some(state) = text(row, "reviewEnd") {
                run.state = printable(state);
            }
        }
    }

    pub(super) fn active(&self) -> bool {
        self.worker.is_some()
    }

    /// How it stands, or ended.
    pub(super) fn state(&self) -> &str {
        &self.state
    }

    /// What it has answered so far.
    pub(super) fn answer(&self) -> &str {
        &self.answer
    }

    /// Its agent, with the model it reported once it has.
    pub(super) fn by(&self) -> String {
        match &self.model {
            Some(model) => format!("{} · {model}", self.agent),
            None => self.agent.clone(),
        }
    }

    /// Tells it to stop, when it is at work: whether it was.
    pub(super) fn stop(&mut self) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        self.state = STOPPING.to_owned();
        worker.stop();
        true
    }

    /// How the board lists it, as number `id`.
    pub(super) fn row(&self, id: usize) -> board::Row {
        board::Row {
            who: format!("#{id} · review · {}", self.by()),
            state: self.state.clone(),
            task: board::first_line(&self.task),
            plan: self.plan.clone(),
            used: self.spent.short("review"),
            ..board::Row::default()
        }
    }

    /// What it was asked.
    pub(super) fn asked(&self) -> Vec<String> {
        vec![self.task.clone()]
    }

    /// What it has answered so far, while it is at work.
    pub(super) fn going(&self) -> Option<String> {
        (self.active() && !self.answer.is_empty()).then(|| self.answer.clone())
    }
}

impl Chat<'_> {
    pub(super) fn run_command(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: Option<&Turn>,
        line: &str,
    ) -> Result<bool> {
        if line.trim() == "/runs" {
            let status = self.writer_state(turn);
            // A task is named by its first line: what a check sends is many.
            let task = turn.and_then(|t| t.task.lines().next());
            screen.aside(&format!(
                "Writer · {} · {status}  {}",
                self.working(),
                printable(task.unwrap_or_default())
            ))?;
            if let Some(waiting) = &self.review_approval {
                let kind = match waiting.kind().0 {
                    "evaluation" => "Evaluation",
                    "run" => "Run",
                    "check" => "Check",
                    _ => "Review",
                };
                screen.aside(&format!(
                    "{kind} · {} · needs approval  {}",
                    waiting.agent,
                    printable(&waiting.task)
                ))?;
            }
            for (index, one) in self.runs.iter().enumerate() {
                let id = index + 1;
                let line = match one {
                    Beside::Review(run) => format!(
                        "#{id} · {} · {} · {}  {}",
                        run.agent,
                        run.model.as_deref().unwrap_or("model unreported"),
                        run.state,
                        printable(&run.task)
                    ),
                    Beside::Run(run) => {
                        let asks = self.asks.iter().any(|(asking, _)| *asking == id);
                        run.listed(id, asks)
                    }
                };
                screen.aside(&line)?;
            }
        } else if line.trim() == "/board" {
            self.board_asked(screen)?;
        } else if let Some(id) = chat_command(line, "stop") {
            let named = runs::numbered(id).and_then(|n| super::nth_mut(&mut self.runs, n));
            match named.and_then(|one| one.stop().then(|| one.kind())) {
                Some(what) => screen.aside(&format!("(stopping {what} {id})"))?,
                None => {
                    screen.aside("(no active review or run with that number; /runs lists them)")?;
                }
            }
        } else if let Some(rest) = chat_command(line, "run") {
            self.run_asked(screen, rest)?;
        } else if let Some(rest) = chat_command(line, "eval") {
            self.eval_asked(screen, rest)?;
        } else if let Some(rest) = chat_command(line, "remember") {
            self.remember(screen, rest)?;
        } else if let Some(rest) = chat_command(line, "memory") {
            self.memory(screen, rest)?;
        } else if let Some(rest) = chat_command(line, "diff") {
            self.diff(screen, rest)?;
        } else if let Some(args) = chat_command(line, "ask") {
            let Some((id, question)) = args.split_once(char::is_whitespace) else {
                screen.aside("Usage: /ask <agent> <question>")?;
                return Ok(true);
            };
            let Some(agent) = self.added(id) else {
                screen.aside(NO_SUCH_AGENT)?;
                return Ok(true);
            };
            let task = lines(question.trim());
            if let Some(why) = self.unapproved(screen, "a review") {
                screen.aside(&why)?;
                return Ok(true);
            }
            screen.shown(
                &format!(
                    "Review with {agent}\nThe reviewer {REACH} No chat history is \
                     sent.\nQuestion:"
                ),
                &task,
            )?;
            let memories = self.opening_shown(screen, "The reviewer")?;
            screen.aside("Start this review?")?;
            self.review_approval = Some(Approval::asked(agent, task, None, memories));
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// How the writer stands, in `turn` where it has one, as `/runs` and
    /// the board say.
    pub(super) fn writer_state(&self, turn: Option<&Turn>) -> &'static str {
        match turn {
            Some(t) if !t.asks.is_empty() => "needs permission",
            Some(t) if t.cancelling => "stopping",
            Some(_) => "working",
            None => match self.pending.as_ref().map(|pending| &pending.asked) {
                Some(Asked::Send { .. }) => "handoff needs approval",
                Some(Asked::PutBack(_)) => "files to put back need approval",
                Some(Asked::Keep(_)) => "a run's changes to keep need approval",
                Some(Asked::Discard(runs)) if runs.len() > 1 => "runs to discard need approval",
                Some(Asked::Discard(_)) => "a run to discard needs approval",
                None if self.check.is_some() => "waiting on a check",
                None => "idle",
            },
        }
    }

    /// The agent the person added that `name` names: by its id or, where
    /// one alone has it, by its short one.
    pub(super) fn added(&self, name: &str) -> Option<String> {
        let agents = self.place.agents.iter();
        let ids: Vec<&str> = agents.map(|(agent, _)| agent.as_str()).collect();
        named_among(&ids, name).map(str::to_owned)
    }

    /// Why `what`, with its article, cannot be shown for a yes now, when it
    /// cannot: a yes is taken only from a person at an interactive prompt,
    /// one at a time.
    pub(super) fn unapproved(&self, screen: &Screen<'_, '_>, what: &str) -> Option<String> {
        if self.input_closed || screen.prompt.is_none() {
            return Some(format!(
                "(starting {what} requires approval at an interactive chat prompt)"
            ));
        }
        let waiting = self.review_approval.as_ref()?;
        Some(format!("(answer the pending {} first)", waiting.kind().0))
    }

    /// Starts a review by `agent`, called `task` where reviews are listed,
    /// once that is saved: asked `sent`, when its question is more than
    /// that name, its session opening with `memories`. Its number, or none
    /// when it did not start, which is said.
    pub(super) fn start_review(
        &mut self,
        screen: &mut Screen<'_, '_>,
        agent: &str,
        task: &str,
        sent: Option<String>,
        memories: Option<&Block>,
    ) -> Result<Option<usize>> {
        let id = self.runs.len() + 1;
        let row = json!({"reviewRun":id,"reviewAgent":agent,"reviewTask":task});
        let row = changes::with(row, "reviewSent", sent.as_deref());
        if self.record.checkpoint(row).is_err() {
            screen.aside("(review did not start: its approval could not be saved)")?;
            return Ok(None);
        }
        let mut run = Run {
            agent: agent.to_owned(),
            task: task.to_owned(),
            state: "starting".to_owned(),
            ..Run::default()
        };
        let question = Block::before(memories, sent.unwrap_or_else(|| task.to_owned()));
        let started = match (self.place.review)(agent, id, question) {
            Ok(worker) => {
                screen.aside(&format!("(review #{id} · {agent} · starting)"))?;
                run.worker = Some(worker);
                if let Some(block) = memories {
                    self.gave(&format!("review #{id} · {agent}"), block);
                }
                true
            }
            Err(e) => {
                run.state = failed(&format!("{e:#}"), false);
                self.record
                    .write(json!({"reviewRun":id,"reviewEnd":run.state}));
                screen.aside(&format!("(review #{id} · {})", run.state))?;
                false
            }
        };
        self.runs.push(Beside::Review(Box::new(run)));
        Ok(started.then_some(id))
    }

    /// Takes `line` as the person's answer to the review, check or run
    /// shown for a yes; `in_turn` says whether a turn is going.
    pub(super) fn approve_review(
        &mut self,
        screen: &mut Screen<'_, '_>,
        line: &str,
        in_turn: bool,
    ) -> Result<()> {
        let Some(a) = self.review_approval.take() else {
            return Ok(());
        };
        let Some(approved) = screen.confirmation(a.shown, line)? else {
            self.review_approval = Some(a);
            return Ok(());
        };
        if let Some(wanted) = a.eval {
            return if approved {
                self.start_eval(screen, wanted, in_turn)
            } else {
                screen.aside("(evaluation declined)")
            };
        }
        match (approved, a.run, a.check) {
            (true, Some(wanted), _) => self.start_run(screen, wanted, in_turn),
            (true, None, Some(opening)) => self.check_begun(screen, a.agent, opening, a.memories),
            (true, None, None) => {
                self.start_review(screen, &a.agent, &a.task, None, a.memories.as_ref())?;
                Ok(())
            }
            (false, Some(_), _) => screen.aside("(run declined)"),
            (false, None, Some(_)) => screen.aside("(check declined)"),
            (false, None, None) => screen.aside("(review declined)"),
        }
    }

    /// Takes what review `id` says. The turn that begins, when its end
    /// sends the working agent what a check found.
    pub(super) fn review_event(
        &mut self,
        screen: &mut Screen<'_, '_>,
        id: usize,
        update: Update,
        writing: bool,
    ) -> Result<Option<Turn>> {
        let Some(Beside::Review(run)) = super::nth_mut(&mut self.runs, id) else {
            return Ok(None);
        };
        match update {
            Update::Working(model) => {
                if run.state != STOPPING {
                    run.state = "working".to_owned();
                }
                screen.aside(&format!(
                    "(review #{id} · {} · {model} · {})",
                    run.agent, run.state
                ))?;
                self.record
                    .write(json!({"reviewRun":id,"reviewModel":model}));
                run.model = Some(model);
            }
            Update::Text(text) => run.answer.push_str(&text),
            Update::Revised(text) => run.answer = text,
            Update::Plan(plan) => run.plan = board::steps(&plan),
            Update::Used(usage) => run.used = Some(usage),
            Update::End(state) => {
                run.worker.take();
                let stopped = run.state == STOPPING;
                run.state = state;
                // One that never reached a model has used nothing to count.
                if run.model.is_some() {
                    let said = run.used.take();
                    run.spent.count(said.as_ref());
                    if let Some(used) =
                        Use::of(&mut self.used, &run.agent, &run.agent, Role::Reviewer)
                    {
                        used.count(said.as_ref());
                    }
                }
                let signed = format!(
                    "{} · {} · review #{id}",
                    run.agent,
                    run.model.as_deref().unwrap_or("model unreported")
                );
                screen.note(&format!("[{signed} · {}]", run.state))?;
                for line in lines(run.answer.trim_end()).lines() {
                    screen.note(&format!("  | {line}"))?;
                }
                let text = format!(
                    "Review question: {}\n{}\n{}",
                    run.task,
                    run.state,
                    run.answer.trim_end()
                );
                self.record.push(
                    Entry::Agent {
                        by: signed.clone(),
                        text: text.clone(),
                        files: Vec::new(),
                        review: true,
                        beside: Some(id),
                    },
                    json!({"reviewRun":id,"reviewEnd":run.state,"reviewBy":run.agent,"signed":signed,"text":text}),
                );
                if writing {
                    screen.note(&format!("[Writer · {}]", self.working()))?;
                }
                let entry = self.record.entries.len().saturating_sub(1);
                return self.looked(screen, id, stopped, entry);
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopening_keeps_finished_and_interrupted_reviews_without_restarting_them() {
        let all = super::super::restore(&[
            json!({"reviewRun":1,"reviewAgent":"first","reviewTask":"look at save"}),
            json!({"reviewRun":1,"reviewModel":"small"}),
            json!({"reviewRun":1,"reviewEnd":"finished"}),
            json!({"reviewRun":2,"reviewAgent":"second","reviewTask":"look at retry"}),
            json!({"reviewRun":2,"reviewModel":"large"}),
        ]);
        let runs: Vec<&Run> = all
            .iter()
            .map(|one| match one {
                Beside::Review(run) => &**run,
                Beside::Run(_) => panic!("a review's lines made a run"),
            })
            .collect();
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().all(|r| !r.active()));
        assert_eq!(runs[0].state, "finished");
        assert_eq!(runs[1].task, "look at retry");
        assert_eq!(runs[1].agent, "second");
        assert_eq!(runs[1].model.as_deref(), Some("large"));
        assert_eq!(runs[1].state, "interrupted; result unknown");
    }

    /// A reviewer gone before it is asked anything has disconnected, as one
    /// that goes before it answers.
    #[cfg(unix)]
    #[test]
    fn a_reviewer_gone_before_it_is_asked_has_disconnected() {
        let (heard, events) = mpsc::channel();
        let (gone, went) = mpsc::channel();
        let mut agent = Agent::start(
            std::path::Path::new("/bin/sh"),
            &["-c".to_owned(), "exit 3".to_owned()],
            std::path::Path::new("/"),
            None,
            move |message: Incoming| {
                let closed = matches!(message, Incoming::Closed);
                let _ = heard.send(Some(message));
                if closed {
                    let _ = gone.send(());
                }
            },
        )
        .unwrap();
        // It has exited, and said so, before the review writes to it. A
        // child another test is starting can hold its input open an instant
        // longer.
        went.recv().unwrap();
        while agent.notify(acp::cancel("s1")).is_ok() {
            std::thread::yield_now();
        }
        let why = request(&mut agent, &events, acp::initialize()).unwrap_err();
        assert_eq!(why.to_string(), DISCONNECTED);
    }
}
