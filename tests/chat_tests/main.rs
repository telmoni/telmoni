//! A chat held through the library with a stand-in agent: what is sent,
//! what is drawn, and what happens when the agent or the person stops.
//!
//! ⚠ Nothing here sleeps or races: the person's lines are fed either before
//! the chat starts or when a given text has been drawn.

#![cfg(unix)]

#[path = "../support/mod.rs"]
mod support;

mod agents;
mod basics;
mod board;
mod changes;
mod check_outside;
mod checks;
mod evals;
mod handover;
mod memories;
mod models;
mod modes;
mod quitting;
mod runs;
mod usage;
mod versions;

use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};

use serde_json::json;
use std::time::Duration;
use support::{
    Step, asked, chunk, done, expect, expect_all, offering, opening, opening_as, opening_offering,
    plant_agent, shell, update,
};
use telmoni::acp::{self, Agent, Choice, Incoming, Offer, Patience, Said, SignIn, ask};
use telmoni::chat::board::Key;

use telmoni::chat::{Event, Name, Other, Place, Terminal, run};
use telmoni::commands::check;

static RUN: AtomicU64 = AtomicU64::new(1);

/// A folder of the test's own.
fn scratch() -> PathBuf {
    let n = RUN.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("telmoni-chat-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn stand_in(dir: &std::path::Path, steps: &[Step]) -> (Agent, std::sync::mpsc::Receiver<Incoming>) {
    let script = dir.join("agent");
    plant_agent(&script, steps);
    let (sender, events) = channel();
    let agent = Agent::start(&script, &[], dir, None, move |event| {
        let _ = sender.send(event);
    })
    .unwrap();
    (agent, events)
}

/// What the chat draws, and the events to send once a text has been drawn.
struct Drawn {
    text: Vec<u8>,
    cues: VecDeque<(&'static str, Vec<Event>)>,
    sender: Sender<Event>,
}

impl Write for Drawn {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.text.extend_from_slice(bytes);
        while let Some((cue, _)) = self.cues.front() {
            if !String::from_utf8_lossy(&self.text).contains(cue) {
                break;
            }
            for event in self.cues.pop_front().unwrap().1 {
                self.sender.send(event).unwrap();
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Holds a chat with a stand-in playing `steps`: `typed` is sent before it
/// starts, and each of `cues` when its text has been drawn. Returns how the
/// chat ended and what it drew.
fn chat(
    steps: Vec<Step>,
    typed: Vec<Event>,
    cues: Vec<(&'static str, Vec<Event>)>,
) -> (anyhow::Result<()>, String) {
    let (held, drawn, _) = chat_at_a_terminal(steps, typed, cues, None);
    (held, drawn)
}

/// [`chat`], and with `beside` what a person at a terminal is shown beside
/// the chat itself, with the events to send once a text has been shown there.
fn chat_at_a_terminal(
    steps: Vec<Step>,
    typed: Vec<Event>,
    cues: Vec<(&'static str, Vec<Event>)>,
    beside: Option<Vec<(&'static str, Vec<Event>)>>,
) -> (anyhow::Result<()>, String, String) {
    chat_at_a_terminal_settling(steps, typed, cues, beside, Duration::ZERO)
}

/// [`chat_at_a_terminal`], a permission request answerable only after
/// `settle`.
fn chat_at_a_terminal_settling(
    steps: Vec<Step>,
    typed: Vec<Event>,
    cues: Vec<(&'static str, Vec<Event>)>,
    beside: Option<Vec<(&'static str, Vec<Event>)>>,
    settle: Duration,
) -> (anyhow::Result<()>, String, String) {
    chat_with_others(steps, typed, cues, beside, (settle, false), &Vec::new)
}

/// [`chat_at_a_terminal_settling`], the terminal taking colour or not, with
/// `others` as the person's other agents when the model list asks them.
fn chat_with_others(
    steps: Vec<Step>,
    typed: Vec<Event>,
    cues: Vec<(&'static str, Vec<Event>)>,
    beside: Option<Vec<(&'static str, Vec<Event>)>>,
    (settle, colour): (Duration, bool),
    others: &dyn Fn() -> Vec<Other>,
) -> (anyhow::Result<()>, String, String) {
    let among = Among {
        seconds: Vec::new(),
        others,
        recorded: false,
    };
    let (held, drawn, hints, _) = chat_among(steps, among, typed, cues, beside, (settle, colour));
    (held, drawn, hints)
}

/// The agents beside the first that a chat may start: each an id, a name,
/// and the steps its stand-in plays; and whether the chat is recorded.
struct Among<'a> {
    seconds: Vec<(&'static str, &'static str, Vec<Step>)>,
    others: &'a dyn Fn() -> Vec<Other>,
    recorded: bool,
}

/// [`chat_with_others`] with more agents to start, returning the record too.
fn chat_among(
    steps: Vec<Step>,
    among: Among<'_>,
    typed: Vec<Event>,
    cues: Vec<(&'static str, Vec<Event>)>,
    beside: Option<Vec<(&'static str, Vec<Event>)>>,
    terminal: (Duration, bool),
) -> (anyhow::Result<()>, String, String, String) {
    chat_telling(steps, among, typed, cues, beside, terminal, None)
}

/// [`chat_among`], its terminal told the names a line can start with.
fn chat_telling(
    steps: Vec<Step>,
    among: Among<'_>,
    typed: Vec<Event>,
    cues: Vec<(&'static str, Vec<Event>)>,
    beside: Option<Vec<(&'static str, Vec<Event>)>>,
    (settle, colour): (Duration, bool),
    mut names: Option<&mut dyn FnMut(Vec<Name>)>,
) -> (anyhow::Result<()>, String, String, String) {
    let dir = scratch();
    let script = dir.join("agent");
    plant_agent(&script, &steps);
    for (id, _, steps) in &among.seconds {
        plant_agent(&dir.join(id), steps);
    }
    let (sender, events) = channel();
    let from_agent = sender.clone();
    let agent = Agent::start(&script, &[], &dir, None, move |message: Incoming| {
        let _ = from_agent.send(Event::Agent(0, message));
    })
    .unwrap();
    for event in typed {
        sender.send(event).unwrap();
    }
    let mut hints = beside.map(|cues| Drawn {
        text: Vec::new(),
        cues: cues.into(),
        sender: sender.clone(),
    });
    let starter = sender.clone();
    let start = |id: &str, slot: usize| -> anyhow::Result<Agent> {
        if !among.seconds.iter().any(|(known, _, _)| *known == id) {
            anyhow::bail!("no such agent here");
        }
        let starter = starter.clone();
        Agent::start(&dir.join(id), &[], &dir, None, move |message: Incoming| {
            let _ = starter.send(Event::Agent(slot, message));
        })
    };
    let mut drawn = Drawn {
        text: Vec::new(),
        cues: cues.into(),
        sender,
    };
    let record = dir.join("chats").join("one.jsonl");
    let held = run(
        agent,
        &events,
        &mut drawn,
        hints.as_mut().map(|hints| Terminal {
            hint: hints,
            prompt: None,
            names: match names.as_mut() {
                Some(names) => Some(&mut **names),
                None => None,
            },
            board: None,
            settle,
            colour,
        }),
        Place {
            cwd: &dir,
            first: "fake",
            agents: among
                .seconds
                .iter()
                .map(|(id, name, _)| ((*id).to_owned(), (*name).to_owned()))
                .collect(),
            others: among.others,
            start: &start,
            review: &|_, _, _| anyhow::bail!("no reviewer configured"),
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: Some(dir.join("memories.jsonl")),
            record: among.recorded.then(|| record.clone()),
            files: None,
        },
    );
    let recorded = std::fs::read_to_string(&record).unwrap_or_default();
    #[cfg(unix)]
    if among.recorded {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&record).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "the record is its owner's alone");
        let mode = std::fs::metadata(record.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o777,
            0o700,
            "the chats' folder is its owner's alone"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        drawn.cues.is_empty(),
        "a cue was never drawn: {:?}",
        drawn.cues.front()
    );
    (
        held,
        String::from_utf8(drawn.text).unwrap(),
        hints.map_or_default(|hints| {
            assert!(
                hints.cues.is_empty(),
                "a cue was never shown: {:?}",
                hints.cues.front()
            );
            String::from_utf8(hints.text).unwrap()
        }),
        recorded,
    )
}

fn line(text: &str) -> Event {
    Event::Line(text.to_owned())
}

fn prompt(text: &str) -> Step {
    expect_all(&[
        r#""method":"session/prompt""#,
        r#""sessionId":"s1""#,
        r#""type":"text""#,
        &format!(r#""text":"{text}""#),
    ])
}

/// The answer to the permission request `id`: `outcome`, and the option
/// picked when there is one.
fn answered(id: &str, outcome: &str, option: Option<&str>) -> Step {
    let mut texts = vec![
        format!(r#""id":"{id}""#),
        format!(r#""outcome":"{outcome}""#),
    ];
    texts.extend(option.map(|option| format!(r#""optionId":"{option}""#)));
    Step::Expect(texts)
}

/// A permission request `id` for `title`, with the three usual answers.
fn permission(id: &str, title: &str) -> Step {
    Step::Send(
        json!({ "jsonrpc": "2.0", "id": id, "method": "session/request_permission",
        "params": { "sessionId": "s1", "toolCall": { "toolCallId": "t9", "title": title },
            "options": [
                { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                { "optionId": "always", "name": "Always allow", "kind": "allow_always" },
                { "optionId": "reject", "name": "Reject", "kind": "reject_once" },
            ] } }),
    )
}

/// The second version's answer to the prompt request `id`: taken, not ended.
fn taken(id: u64) -> Step {
    Step::Send(json!({ "jsonrpc": "2.0", "id": id, "result": { "messageId": "m1" } }))
}

/// The second version's word on what the agent is doing.
fn state(state: &str, fields: serde_json::Value) -> Step {
    let mut said = json!({ "state": state });
    if let (Some(said), Some(fields)) = (said.as_object_mut(), fields.as_object()) {
        said.extend(fields.clone());
    }
    update("state_update", said)
}

/// One of the person's other agents that said `sign_in` and, with an id
/// given, that it has that one model, named in capitals.
fn other(id: &str, name: &str, sign_in: SignIn, model: Option<&str>) -> Other {
    let upper = model.map(str::to_uppercase);
    let offered: Vec<(&str, &str)> = model.into_iter().zip(upper.as_deref()).collect();
    other_offering(id, name, sign_in, &offered)
}

/// One of the person's other agents that said `sign_in` and offers
/// `models`, the first chosen; none when it offers none.
fn other_offering(id: &str, name: &str, sign_in: SignIn, models: &[(&str, &str)]) -> Other {
    Other {
        id: id.to_owned(),
        name: name.to_owned(),
        said: Ok(Said {
            version: None,
            sign_in,
            models: models.first().map(|(first, _)| Offer {
                current: (*first).to_owned(),
                choices: models
                    .iter()
                    .map(|(id, name)| Choice {
                        id: (*id).to_owned(),
                        name: (*name).to_owned(),
                        about: None,
                    })
                    .collect(),
            }),
            modes: None,
        }),
        sign_in_with: (id == "codex-acp").then_some("codex login"),
    }
}

/// What a chat drew with the counts of what it sent made `N`: they depend
/// on where the test's folder is.
fn counted(drawn: &str) -> String {
    let mut out = String::new();
    let mut rest = drawn;
    while let Some(at) = rest.find("sent ") {
        let (before, after) = rest.split_at(at + "sent ".len());
        out.push_str(before);
        match after.find(" characters") {
            Some(end) if after.starts_with(|c: char| c.is_ascii_digit()) => {
                out.push('N');
                rest = after.split_at(end).1;
            }
            _ => rest = after,
        }
    }
    out.push_str(rest);
    out
}

/// The record of a chat, the time each line was written left out.
fn lines_of_record(record: &str) -> Vec<serde_json::Value> {
    record
        .lines()
        .map(|line| {
            let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
            value.as_object_mut().unwrap().remove("at");
            value
        })
        .collect()
}

/// The steps of a stand-in that answers one more prompt with `SENT`, should
/// one come, as the request `id`: a chat that drew no `SENT` sent nothing.
fn telling_if_sent(id: u64) -> Vec<Step> {
    let Step::Send(sent) = chunk("SENT") else {
        unreachable!()
    };
    let Step::Send(ended) = done(id, "end_turn") else {
        unreachable!()
    };
    vec![
        shell(&format!(
            "IFS= read -r line && printf '%s\\n' '{sent}' '{ended}'"
        )),
        Step::UntilInputCloses,
    ]
}

/// What a chat must never read: one that has ended reads nothing more.
fn read_on() -> Event {
    Event::InputError("the chat read on after it was told to end".to_owned())
}

/// The end of the turn request `id` began, the agent saying what it used.
fn ended_using(id: u64, stop_reason: &str, usage: serde_json::Value) -> Step {
    Step::Send(json!({ "jsonrpc": "2.0", "id": id,
        "result": { "stopReason": stop_reason, "usage": usage } }))
}

/// What is shown beside a chat, which lets a stand-in waiting on `fifo` go
/// on once `at` has been shown.
struct Releasing {
    shown: Drawn,
    at: &'static str,
    fifo: Option<PathBuf>,
}

impl Write for Releasing {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let written = self.shown.write(bytes)?;
        if String::from_utf8_lossy(&self.shown.text).contains(self.at)
            && let Some(fifo) = self.fifo.take()
        {
            std::fs::write(fifo, b"go\n")?;
        }
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Holds a chat whose editor answers each question it is shown with what
/// `answer` gives for it, and in which the agent `reviewer` can review. The
/// reviewer's stand-in can wait on `release`, a FIFO in its folder, which is
/// written once `released_at` has been shown beside the chat. Returns how
/// the chat ended, what it drew and what was shown beside it.
fn chat_with_a_reviewer(
    reviewer: Vec<Step>,
    typed: Vec<Event>,
    cues: [Vec<(&'static str, Vec<Event>)>; 2],
    answer: &mut dyn FnMut(&str) -> &'static str,
    released_at: Option<&'static str>,
) -> (anyhow::Result<()>, String, String) {
    chat_with_a_writer_and_a_reviewer(None, reviewer, typed, cues, answer, released_at)
}

/// [`chat_with_a_reviewer`], the writer playing `writer`, which opens its
/// session and takes one request more, before it answers a prompt as
/// [`telling_if_sent`] has it. The chat can move to `other`, a second agent
/// that answers its first prompt the same way.
fn chat_with_a_writer_and_a_reviewer(
    writer: Option<Vec<Step>>,
    reviewer: Vec<Step>,
    typed: Vec<Event>,
    cues: [Vec<(&'static str, Vec<Event>)>; 2],
    answer: &mut dyn FnMut(&str) -> &'static str,
    released_at: Option<&'static str>,
) -> (anyhow::Result<()>, String, String) {
    use telmoni::chat::reviews::Worker;
    let dir = scratch();
    let next = if writer.is_some() { 4 } else { 3 };
    let mut writer = writer.unwrap_or_else(opening);
    writer.extend(telling_if_sent(next));
    plant_agent(&dir.join("writer"), &writer);
    plant_agent(&dir.join("reviewer"), &reviewer);
    let mut other = opening_as("Other", serde_json::Value::Null);
    other.extend(telling_if_sent(3));
    plant_agent(&dir.join("other"), &other);
    support::fifo(&dir.join("release"));
    let (tx, rx) = channel();
    let from_agent = tx.clone();
    let agent = Agent::start(&dir.join("writer"), &[], &dir, None, move |message| {
        let _ = from_agent.send(Event::Agent(0, message));
    })
    .unwrap();
    for event in typed {
        tx.send(event).unwrap();
    }
    let [cues, beside] = cues;
    let mut main = Drawn {
        text: Vec::new(),
        cues: cues.into(),
        sender: tx.clone(),
    };
    let mut hints = Releasing {
        shown: Drawn {
            text: Vec::new(),
            cues: beside.into(),
            sender: tx.clone(),
        },
        at: released_at.unwrap_or_default(),
        fifo: released_at.map(|_| dir.join("release")),
    };
    let shown = std::cell::Cell::new(None);
    let mut editor = |question: Option<telmoni::chat::Question>| {
        if question != shown.get()
            && let Some((time, asked)) = question
        {
            tx.send(Event::Edited(answer(asked).to_owned(), Some(time)))
                .unwrap();
        }
        shown.set(question);
    };
    let start = |id: &str, slot: usize| -> anyhow::Result<Agent> {
        anyhow::ensure!(id == "other", "no such agent here");
        let from_other = tx.clone();
        Agent::start(&dir.join("other"), &[], &dir, None, move |message| {
            let _ = from_other.send(Event::Agent(slot, message));
        })
    };
    let launch = |_: &str, number, question: String| {
        anyhow::ensure!(number == 1, "a second review was started");
        let (cwd, command) = (dir.clone(), dir.join("reviewer"));
        Ok(Worker::start(
            number,
            question,
            tx.clone(),
            move |_, sink| Ok((Agent::start(&command, &[], &cwd, None, sink)?, cwd)),
        ))
    };
    let held = run(
        agent,
        &rx,
        &mut main,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut editor),
            names: None,
            board: None,
            settle: Duration::ZERO,
            colour: false,
        }),
        Place {
            cwd: &dir,
            first: "writer",
            agents: vec![
                ("reviewer".into(), "Reviewer".into()),
                ("other".into(), "Other".into()),
            ],
            others: &Vec::new,
            start: &start,
            review: &launch,
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: Some(dir.join("memories.jsonl")),
            record: None,
            files: None,
        },
    );
    let _ = std::fs::remove_dir_all(&dir);
    for (what, left) in [("drawn", &main.cues), ("shown", &hints.shown.cues)] {
        assert!(
            left.is_empty(),
            "a cue was never {what}: {:?}",
            left.front()
        );
    }
    (
        held,
        String::from_utf8(main.text).unwrap(),
        String::from_utf8(hints.shown.text).unwrap(),
    )
}

/// A reviewer's first steps: it opens a session on the model Small and is
/// asked `question`.
fn reviewing(question: &str) -> Vec<Step> {
    let mut steps = opening_offering(offering("small", &[("small", "Small")]));
    steps.push(prompt(question));
    steps
}

/// What the editor of a person who starts a review and then quits answers.
fn yes_then(asked: &str, leaving: &'static str) -> &'static str {
    match asked {
        "yes or no? " => "yes",
        "wait or stop? " => leaving,
        _ => "",
    }
}

const TOO_LARGE: &str = "the files here are more than 256 MiB together";

/// A checkout of a test's own for a chat to be held in, deleted when the
/// test ends: its files in `work`, and beside that a home for the person's
/// Git settings, the stand-in, the chat's record and its snapshots.
struct Checkout(PathBuf);

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Checkout {
    fn new() -> Self {
        let checkout = Self::plain();
        checkout.git(&["init", "--quiet", "--initial-branch=main"]);
        checkout
    }

    /// One whose folder is in no Git working tree.
    fn plain() -> Self {
        let checkout = Self(scratch());
        std::fs::create_dir(checkout.0.join("home")).unwrap();
        std::fs::create_dir(checkout.work()).unwrap();
        checkout
    }

    fn work(&self) -> PathBuf {
        self.0.join("work")
    }

    fn exceed_snapshot_limit(&self) {
        let file = std::fs::File::create(self.work().join("large.bin")).unwrap();
        file.set_len((1 << 28) + 1).unwrap();
    }

    fn environment(&self) -> Vec<(&'static str, std::ffi::OsString)> {
        vec![
            ("HOME", self.0.join("home").into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ]
    }

    /// The person's own Git in the checkout, and what it printed.
    fn git(&self, args: &[&str]) -> String {
        let done = std::process::Command::new("/usr/bin/git")
            .args([
                "-c",
                "user.name=Dev",
                "-c",
                "user.email=dev@example.invalid",
            ])
            .args(args)
            .current_dir(self.work())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .envs(self.environment())
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&done.stderr)
        );
        String::from_utf8_lossy(&done.stdout).into_owned()
    }

    fn write(&self, path: &str, held: &str) {
        let path = self.work().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, held).unwrap();
    }

    /// What the file at `path` holds; none when there is no such file.
    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.work().join(path)).ok()
    }

    /// What Git says of the checkout: its branch and what is staged,
    /// changed and never seen; its commit; its branches; and what is staged.
    fn state(&self) -> [String; 4] {
        [
            self.git(&["status", "--porcelain=v2", "--branch"]),
            self.git(&["rev-parse", "HEAD"]),
            self.git(&["for-each-ref"]),
            self.git(&["diff", "--cached"]),
        ]
    }
}

/// Something to do once a text has been shown beside the chat, after the
/// text waited for before it: an act the chat waits on, as a change the
/// person makes to a file between two turns is, and the lines to type then.
type Then<'a> = (&'static str, Box<dyn FnMut() -> Vec<Event> + 'a>);

fn then<'a>(shown: &'static str, act: impl FnMut() -> Vec<Event> + 'a) -> Then<'a> {
    (shown, Box::new(act))
}

/// Types `text` once `shown` is shown.
fn typing<'a>(shown: &'static str, text: &'static str) -> Then<'a> {
    then(shown, move || vec![line(text)])
}

/// What a chat shows beside itself, and what is done as it does.
struct Acting<'a> {
    text: Vec<u8>,
    /// Where the text last waited for ended.
    from: usize,
    thens: VecDeque<Then<'a>>,
    sender: Sender<Event>,
}

impl Write for Acting<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.text.extend_from_slice(bytes);
        while let Some((shown, _)) = self.thens.front() {
            let rest = &self.text[self.from..];
            let found = rest
                .windows(shown.len())
                .position(|part| part == shown.as_bytes());
            let Some(at) = found else {
                break;
            };
            self.from += at + shown.len();
            let (_, mut act) = self.thens.pop_front().unwrap();
            for event in act() {
                self.sender.send(event).unwrap();
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Holds a chat in `checkout` with a stand-in playing `steps`, its
/// snapshots kept beside its record, doing each of `thens` in turn: a chat
/// reopened, if `checkout` has held one. Returns how it ended, what it
/// drew, what it showed beside that, and its record.
fn chat_in(
    checkout: &Checkout,
    steps: Vec<Step>,
    thens: Vec<Then<'_>>,
) -> (anyhow::Result<()>, String, String, String) {
    chat_in_among(checkout, steps, Vec::new(), thens)
}

/// [`chat_in`], with `seconds` as the agents beside the first that the
/// chat may start: each an id, a name, and the steps its stand-in plays.
fn chat_in_among(
    checkout: &Checkout,
    steps: Vec<Step>,
    seconds: Vec<(&'static str, &'static str, Vec<Step>)>,
    thens: Vec<Then<'_>>,
) -> (anyhow::Result<()>, String, String, String) {
    let script = checkout.0.join("agent");
    plant_agent(&script, &steps);
    for (id, _, steps) in &seconds {
        plant_agent(&checkout.0.join(id), steps);
    }
    let work = checkout.work();
    let (sender, events) = channel();
    let from_agent = sender.clone();
    let agent = Agent::start(&script, &[], &work, None, move |message: Incoming| {
        let _ = from_agent.send(Event::Agent(0, message));
    })
    .unwrap();
    let starter = sender.clone();
    let start = |id: &str, slot: usize| -> anyhow::Result<Agent> {
        if !seconds.iter().any(|(known, _, _)| *known == id) {
            anyhow::bail!("no such agent here");
        }
        let starter = starter.clone();
        let script = checkout.0.join(id);
        Agent::start(&script, &[], &work, None, move |message: Incoming| {
            let _ = starter.send(Event::Agent(slot, message));
        })
    };
    let mut hints = Acting {
        text: Vec::new(),
        from: 0,
        thens: thens.into(),
        sender,
    };
    let mut drawn = Vec::new();
    let record = checkout.0.join("chats").join("one.jsonl");
    let held = run(
        agent,
        &events,
        &mut drawn,
        Some(Terminal {
            hint: &mut hints,
            prompt: None,
            names: None,
            board: None,
            settle: Duration::ZERO,
            colour: false,
        }),
        Place {
            cwd: &work,
            first: "fake",
            agents: seconds
                .iter()
                .map(|(id, name, _)| ((*id).to_owned(), (*name).to_owned()))
                .collect(),
            others: &Vec::new,
            start: &start,
            review: &|_, _, _| anyhow::bail!("no reviewer here"),
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: None,
            record: Some(record.clone()),
            files: Some((record.with_extension("files"), checkout.environment())),
        },
    );
    assert!(
        hints.thens.is_empty(),
        "never shown: {:?}",
        hints.thens.front().map(|(shown, _)| shown)
    );
    (
        held,
        String::from_utf8(drawn).unwrap(),
        String::from_utf8(hints.text).unwrap(),
        std::fs::read_to_string(&record).unwrap_or_default(),
    )
}

/// The snapshot a line of a record names.
fn snapshot(row: &serde_json::Value) -> String {
    row["snapshot"].as_str().unwrap().to_owned()
}

/// The snapshots the record of the chat in `checkout` names so far, in its
/// order.
fn snapshots(checkout: &Checkout) -> Vec<String> {
    let record = checkout.0.join("chats").join("one.jsonl");
    lines_of_record(&std::fs::read_to_string(record).unwrap())
        .iter()
        .filter(|row| row.get("snapshot").is_some())
        .map(snapshot)
        .collect()
}

/// What a chat in which an agent can check is held with.
struct Checking<'a> {
    /// The stand-in each look of the checker plays, in the order they start.
    looks: Vec<Vec<Step>>,
    /// What is done as texts are drawn in the chat, and shown beside it.
    drawn: Vec<Then<'a>>,
    beside: Vec<Then<'a>>,
    /// What the editor answers each question it is shown.
    answer: &'a mut dyn FnMut(&str) -> &'static str,
    /// What is typed just before the end of the first review reaches the chat.
    before_end: Vec<Event>,
}

/// Holds a chat in `checkout` at an interactive prompt, a stand-in playing
/// `writer` and the person's other agent, `checker`, able to review: a chat
/// reopened, if `checkout` has held one. `typed` is sent before it starts.
/// Returns how it ended, what it drew, what it showed beside that, and its
/// record.
fn chat_checking(
    checkout: &Checkout,
    writer: Vec<Step>,
    typed: Vec<Event>,
    checking: Checking<'_>,
) -> (anyhow::Result<()>, String, String, String) {
    use telmoni::chat::reviews::{Update, Worker};
    let script = checkout.0.join("agent");
    plant_agent(&script, &writer);
    for (at, look) in checking.looks.iter().enumerate() {
        plant_agent(&checkout.0.join(format!("look-{}", at + 1)), look);
    }
    let work = checkout.work();
    let (sender, events) = channel();
    let from_agent = sender.clone();
    let agent = Agent::start(&script, &[], &work, None, move |message: Incoming| {
        let _ = from_agent.send(Event::Agent(0, message));
    })
    .unwrap();
    for event in typed {
        sender.send(event).unwrap();
    }
    // What a review says reaches the chat through here, so that a line can
    // be typed between its last answer and its end.
    let (reviewing, reviewed) = channel();
    let (to_chat, mut before_end) = (sender.clone(), checking.before_end);
    std::thread::spawn(move || {
        for event in reviewed {
            if matches!(event, Event::Review(_, Update::End(_))) {
                for typed in before_end.drain(..) {
                    let _ = to_chat.send(typed);
                }
            }
            let _ = to_chat.send(event);
        }
    });
    let started = std::cell::Cell::new(0);
    let launch = |id: &str, number: usize, question: String| {
        anyhow::ensure!(id == "checker", "it is no longer found on this machine");
        started.set(started.get() + 1);
        let command = checkout.0.join(format!("look-{}", started.get()));
        anyhow::ensure!(command.exists(), "a look nobody planned was started");
        let cwd = work.clone();
        Ok(Worker::start(
            number,
            question,
            reviewing.clone(),
            move |_, sink| Ok((Agent::start(&command, &[], &cwd, None, sink)?, cwd)),
        ))
    };
    let mut drawn = Acting {
        text: Vec::new(),
        from: 0,
        thens: checking.drawn.into(),
        sender: sender.clone(),
    };
    let mut hints = Acting {
        text: Vec::new(),
        from: 0,
        thens: checking.beside.into(),
        sender: sender.clone(),
    };
    let (shown, answer) = (std::cell::Cell::new(None), checking.answer);
    let mut editor = |question: Option<telmoni::chat::Question>| {
        if question != shown.get()
            && let Some((time, asked)) = question
        {
            let line = answer(asked).to_owned();
            sender.send(Event::Edited(line, Some(time))).unwrap();
        }
        shown.set(question);
    };
    let record = checkout.0.join("chats").join("one.jsonl");
    let held = run(
        agent,
        &events,
        &mut drawn,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut editor),
            names: None,
            board: None,
            settle: Duration::ZERO,
            colour: false,
        }),
        Place {
            cwd: &work,
            first: "fake",
            agents: vec![
                ("fake".to_owned(), "Fake".to_owned()),
                ("checker".to_owned(), "Checker".to_owned()),
            ],
            others: &Vec::new,
            start: &|_, _| anyhow::bail!("no such agent here"),
            review: &launch,
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: Some(checkout.0.join("memories.jsonl")),
            record: Some(record.clone()),
            files: Some((record.with_extension("files"), checkout.environment())),
        },
    );
    for (what, left) in [("drawn", &drawn.thens), ("shown", &hints.thens)] {
        let next = left.front().map(|(shown, _)| shown);
        assert!(left.is_empty(), "never {what}: {next:?}");
    }
    (
        held,
        String::from_utf8(drawn.text).unwrap(),
        String::from_utf8(hints.text).unwrap(),
        std::fs::read_to_string(&record).unwrap_or_default(),
    )
}

/// A step that keeps the next message a stand-in is sent in `kept`, a file
/// of the test's, to be set beside what the chat showed and recorded.
fn keeping(kept: &std::path::Path) -> Step {
    shell(&format!(
        "IFS= read -r line || exit 7\nprintf '%s\\n' \"$line\" >'{}'",
        kept.display()
    ))
}

/// The texts of the prompt a stand-in kept in `kept`.
fn kept(kept: &std::path::Path) -> Vec<String> {
    let sent: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(kept).unwrap()).unwrap();
    assert_eq!(sent["method"], "session/prompt");
    let parts = sent["params"]["prompt"].as_array().unwrap();
    let text = |part: &serde_json::Value| part["text"].as_str().unwrap().to_owned();
    parts.iter().map(text).collect()
}

/// The first steps of a writer whose work is then checked: asked to make
/// `a.txt` say three, it makes it say two.
fn wrote_two() -> Vec<Step> {
    let mut steps = opening();
    steps.extend([
        prompt("make a.txt say three"),
        shell("printf 'two\\n' >a.txt"),
        chunk("It says two now."),
        done(3, "end_turn"),
    ]);
    steps
}

/// A look by the checker: it opens a session on the model Small, keeps
/// what it is asked in `kept`, and answers `said`.
fn look(kept: &std::path::Path, said: &str) -> Vec<Step> {
    let mut steps = opening_offering(offering("small", &[("small", "Small")]));
    steps.extend([
        keeping(kept),
        chunk(said),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    steps
}

/// A checkout whose `a.txt` says one.
fn says_one() -> Checkout {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout
}

fn committed_one() -> Checkout {
    let checkout = says_one();
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    checkout
}

/// What the first line of a chat whose work is then checked asks.
const ASKED: &str = "make a.txt say three";

/// What a checker that finds the mistake answers.
const FOUND: &str =
    "FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\nCHECK: findings\n";

/// What is shown once the first turn has ended.
const CHANGED: &str = "(this turn changed 1 file; /changes shows it and /undo puts it back)\n";

/// What a checker is told of where it is, and what it is asked for.
const CHECK_HEAD: &str = "(From Telmoni, a terminal chat a developer holds with their coding \
    agents. They ask you to check a change made in it, before they read it themselves. You are \
    in a copy of the project's files as they are now, made for this check: read them, \
    and run what you can, but change nothing, there or anywhere else. What was said \
    in the chat is told to you below: the agents' work is theirs, not yours.)\n";

/// What a checker is told and asked when it looks again.
const AGAIN_HEAD: &str = "(From Telmoni, a terminal chat a developer holds with their coding \
    agents. In a session before this one you checked a change made in it, and Fake, the agent \
    working there, was sent what you found. Its answer is below. You are in a copy of the project's files as they are now, made for this check: read them, \
    and run what you can, but change nothing, there or anywhere else.)\n";

/// What the working agent is sent with the one finding of [`FOUND`].
const TO_FIX: &str = "Check by checker · Small: fix or answer its 1 finding\n\
    (From Telmoni, the terminal chat you are in. The developer had checker · Small, another \
    agent, check what this chat's turns changed. It read a copy of the files and could change \
    nothing. What it found is below as it wrote it: it is another agent's view, and may be \
    wrong.)\n\n\
    FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n\n\
    For each finding, either fix it in the files, or leave them as they are and say why it \
    should stand. Then end your answer with a line for each finding, in this form:\n\
    FIXED <number>: <what you changed>\n\
    ANSWER <number>: <why it stands as it is>\n\
    checker · Small is sent your answer and what you changed, and looks once more.\n";

/// What the person is shown before a check with the brief `brief` starts.
fn preview(brief: &str) -> String {
    let quoted: String = brief.lines().map(|line| format!("  | {line}\n")).collect();
    format!(
        "Check with checker\n\
         The checker works in a copy of the tracked and unignored files in this folder, uncommitted changes included. Links, .env-prefixed files, credentials.json, scratch and target are left out of it. It is not closed off: it runs as you run it, signed in as you are, and can reach what you can. It is sent what follows, \
         and no more of the chat:\n\
         {quoted}\
         ? Start this check? yes starts it: what checker finds goes to Fake to fix or answer, \
         and checker is sent that answer and looks once more; no starts nothing\n"
    )
}

/// The working agent of [`wrote_two`], which then makes the file say three
/// on what a check sends it, says `said`, and goes on with `more`.
fn fixes(said: &str, more: Vec<Step>) -> Vec<Step> {
    let mut writer = wrote_two();
    writer.extend([
        expect(r#""text":"Check by checker · Small: fix or answer its "#),
        shell("printf 'three\\n' >a.txt"),
        chunk(said),
        done(4, "end_turn"),
    ]);
    writer.extend(more);
    writer
}

/// What is drawn when the one finding of [`FOUND`] is settled.
const SETTLED: &str = "(Check by checker · Small: Fake fixed or answered its 1 finding, and it \
    takes each as settled)\n";

/// What a check outside a chat is held with, beside its checkout.
struct Outside<'a> {
    /// What the checker's stand-in plays; none plants none.
    checker: Option<Vec<Step>>,
    /// What is sent before the check starts.
    typed: Vec<Event>,
    /// What is done as texts are shown beside what the check prints.
    beside: Vec<Then<'a>>,
    /// What is sent just before the checker's end reaches the check.
    before_end: Vec<Event>,
    /// Whether a person is there to ask, and how long a question waits.
    at_terminal: bool,
    settle: Duration,
}

impl Outside<'_> {
    /// At a terminal, a person answering `typed` to what they are asked,
    /// and the checker playing `checker`.
    fn answering(checker: Vec<Step>, typed: &str) -> Self {
        Self {
            checker: Some(checker),
            typed: vec![line(typed)],
            beside: Vec::new(),
            before_end: Vec::new(),
            at_terminal: true,
            settle: Duration::ZERO,
        }
    }
}

/// Holds a check of `checkout` outside any chat, the agent `checker` a
/// stand-in. Returns how it ended, what it printed, what it showed beside
/// that, and how many checkers it started.
fn check_outside(
    checkout: &Checkout,
    with: Outside<'_>,
) -> (anyhow::Result<check::Outcome>, String, String, usize) {
    let mut printed = Vec::new();
    let (ended, hints, started) = check_outside_to(checkout, with, &mut printed);
    (ended, String::from_utf8(printed).unwrap(), hints, started)
}

/// [`check_outside`], what it prints written to `printed`.
fn check_outside_to(
    checkout: &Checkout,
    with: Outside<'_>,
    printed: &mut dyn Write,
) -> (anyhow::Result<check::Outcome>, String, usize) {
    use telmoni::chat::reviews::{Update, Worker};
    let script = checkout.0.join("checker");
    if let Some(steps) = &with.checker {
        plant_agent(&script, steps);
    }
    let work = checkout.work();
    let (sender, events) = channel();
    for event in with.typed {
        sender.send(event).unwrap();
    }
    // What the checker says reaches the check through here, so that a key
    // can be pressed between its last answer and its end.
    let (looking, looked) = channel();
    let (to_check, mut before_end) = (sender.clone(), with.before_end);
    std::thread::spawn(move || {
        for event in looked {
            if matches!(event, Event::Review(_, Update::End(_))) {
                for pressed in before_end.drain(..) {
                    let _ = to_check.send(pressed);
                }
            }
            let _ = to_check.send(event);
        }
    });
    let started = std::cell::Cell::new(0);
    let start = |brief: String| {
        started.set(started.get() + 1);
        let (command, cwd) = (script.clone(), work.clone());
        Worker::start(check::LOOK, brief, looking.clone(), move |_, sink| {
            Ok((Agent::start(&command, &[], &cwd, None, sink)?, cwd))
        })
    };
    let mut hints = Acting {
        text: Vec::new(),
        from: 0,
        thens: with.beside.into(),
        sender: sender.clone(),
    };
    let memories = checkout.0.join("memories.jsonl");
    let ended = check::run(
        check::Place {
            cwd: &work,
            agent: "checker",
            events: &events,
            git_environment: &checkout.environment(),
            at_terminal: with.at_terminal,
            settle: with.settle,
            start: &start,
            memories: Some(&memories),
        },
        printed,
        &mut hints,
    );
    let next = hints.thens.front().map(|(shown, _)| shown);
    assert!(hints.thens.is_empty(), "never shown: {next:?}");
    (ended, String::from_utf8(hints.text).unwrap(), started.get())
}

/// A checkout whose last commit has `a.txt` say one and `kept.txt` stay,
/// and whose working files have `a.txt` say two, a file the commit lacks,
/// and one that may hold a secret.
fn says_two_uncommitted() -> Checkout {
    let checkout = says_one();
    checkout.write("kept.txt", "kept\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    checkout.write("a.txt", "two\n");
    checkout.write("new.txt", "new\n");
    checkout.write(".env", "KEY=synthetic-value\n");
    checkout
}

/// What the checker of a change no chat made is told of where it is, and
/// what it is asked for.
const OUTSIDE_HEAD: &str = "(From Telmoni, a program a developer runs their coding agents \
    with. They ask you to check a change in their working files, before they commit it. You \
    are in a copy of the project's files as they are now, made for this check: read them, \
    and run what you can, but change nothing, there or anywhere else.)\n";

/// What the person is shown before a check outside a chat, with the brief
/// `brief`, starts.
fn preview_outside(brief: &str) -> String {
    let quoted: String = brief.lines().map(|line| format!("  | {line}\n")).collect();
    format!(
        "Check with checker\n\
         The checker works in a copy of the tracked and unignored files in this folder, uncommitted changes included. Links, .env-prefixed files, credentials.json, scratch and target are left out of it. It is not closed off: it runs as you run it, signed in as you are, and can reach what you can. It is sent what follows, \
         and nothing else:\n\
         {quoted}\
         ? Start this check? yes starts it: what checker finds is printed here, for you; no \
         starts nothing\n"
    )
}

/// The columns and lines of the terminal a test's board is drawn on.
const BOARD: (usize, usize) = (120, 24);

/// `key`, pressed on the board.
fn key(key: Key) -> Event {
    Event::Board(Some(key), BOARD)
}

/// Each frame a test's board was given, none for the screen given back.
type Frames = Vec<Option<Vec<String>>>;

/// A terminal's board in a test: the frames it is given, and what is done
/// as a frame holds each text.
struct Showing<'a> {
    frames: Option<&'a mut Frames>,
    thens: VecDeque<Then<'a>>,
    sender: Sender<Event>,
}

impl Showing<'_> {
    fn show(&mut self, frame: Option<Vec<String>>) {
        // A terminal says its size once the board has taken the screen.
        if frame.as_ref().is_some_and(Vec::is_empty) {
            self.sender.send(Event::Board(None, BOARD)).unwrap();
        }
        let text = frame.as_ref().map_or_default(|lines| lines.join("\n"));
        while self
            .thens
            .front()
            .is_some_and(|(shown, _)| text.contains(shown))
        {
            let (_, mut act) = self.thens.pop_front().unwrap();
            for event in act() {
                self.sender.send(event).unwrap();
            }
        }
        if let Some(frames) = self.frames.as_mut() {
            frames.push(frame);
        }
    }

    /// Every text waited for was on the board; its frames are the test's
    /// to read again.
    fn done(self) {
        let next = self.thens.front().map(|(shown, _)| shown);
        assert!(self.thens.is_empty(), "never on the board: {next:?}");
    }
}

/// What a chat in which runs can start is held with.
struct Running<'a> {
    /// The stand-in each run's agent plays, in the order they start.
    runs: Vec<Vec<Step>>,
    /// The models the person's other agent, `runner`, says it offers.
    models: &'a [(&'a str, &'a str)],
    /// What is done as texts are drawn in the chat, and shown beside it.
    drawn: Vec<Then<'a>>,
    beside: Vec<Then<'a>>,
    /// What the editor answers each question it is shown: nothing leaves
    /// the question to a line typed later.
    answer: &'a mut dyn FnMut(&str) -> Option<&'static str>,
    /// How long a question must have been shown before a line answers it.
    settle: Duration,
    /// Whether the chat is recorded, and so keeps its snapshots and runs.
    recorded: bool,
    /// Told each time a run's permission request has reached the chat's
    /// events, behind whatever reached them first.
    asked: Option<Sender<()>>,
    /// The board, where the terminal shows one: the frames it is given,
    /// and what is done as a frame holds each text.
    board: Option<(&'a mut Frames, Vec<Then<'a>>)>,
}

/// The editor of a person who says yes to each yes or no, and leaves any
/// other question to a line typed later.
fn yes(asked: &str) -> Option<&'static str> {
    (asked == "yes or no? ").then_some("yes")
}

/// How Git reads a run's checkout in a test: as this machine has it.
#[expect(
    clippy::unnecessary_wraps,
    reason = "it stands where a view that can fail is asked for"
)]
fn plain_view(
    tree: &std::path::Path,
    store: &std::path::Path,
    own: &std::path::Path,
) -> anyhow::Result<telmoni::chat::runs::View> {
    Ok(telmoni::chat::runs::View {
        start: vec!["/usr/bin/git".into()],
        store: store.to_owned(),
        work: tree.to_owned(),
        own: own.to_owned(),
    })
}

/// How a project's tests are started in a test: `command`, with the shell,
/// in the folder `within` of the checkout `tree`, as this machine has it.
#[expect(
    clippy::unnecessary_wraps,
    reason = "it stands where a start that can fail is asked for"
)]
fn plain_tests(
    command: &str,
    tree: &std::path::Path,
    within: &std::path::Path,
) -> anyhow::Result<(std::process::Command, Box<dyn Send>)> {
    let mut folder = tree.to_owned();
    folder.extend(within.components());
    let mut start = std::process::Command::new("/bin/sh");
    start.args(["-c", command]).current_dir(folder);
    Ok((start, Box::new(())))
}

/// Holds a chat in `checkout` at an interactive prompt, a stand-in playing
/// `writer` and the person's other agent, `runner`, able to work in runs:
/// a chat reopened, if `checkout` has held one. `typed` is sent before it
/// starts. Returns how it ended, what it drew, what it showed beside that,
/// and its record.
fn chat_running(
    checkout: &Checkout,
    writer: Vec<Step>,
    typed: Vec<Event>,
    running: Running<'_>,
) -> (anyhow::Result<()>, String, String, String) {
    chat_running_with(checkout, writer, typed, running, std::convert::identity)
}

fn chat_running_with(
    checkout: &Checkout,
    writer: Vec<Step>,
    typed: Vec<Event>,
    running: Running<'_>,
    run_event: fn(Incoming) -> Incoming,
) -> (anyhow::Result<()>, String, String, String) {
    use telmoni::chat::runs::{Start, Worker};
    let script = checkout.0.join("agent");
    plant_agent(&script, &writer);
    for (at, run) in running.runs.iter().enumerate() {
        plant_agent(&checkout.0.join(format!("run-{}", at + 1)), run);
    }
    let work = checkout.work();
    let (sender, events) = channel();
    let from_agent = sender.clone();
    let agent = Agent::start(&script, &[], &work, None, move |message: Incoming| {
        let _ = from_agent.send(Event::Agent(0, message));
    })
    .unwrap();
    for event in typed {
        sender.send(event).unwrap();
    }
    // Each run's updates reach the chat through here.
    let (to_chat, from_runs) = channel();
    let (forward, asked) = (sender.clone(), running.asked);
    std::thread::spawn(move || {
        for event in from_runs {
            let asks = matches!(event, Event::Run(_, telmoni::chat::runs::Update::Asks(..)));
            if forward.send(event).is_err() {
                break;
            }
            if let Some(asked) = asked.as_ref().filter(|_| asks) {
                let _ = asked.send(());
            }
        }
    });
    let started = std::cell::Cell::new(0);
    let begin = |start: Start| {
        anyhow::ensure!(
            start.agent == "runner",
            "it is no longer found on this machine"
        );
        started.set(started.get() + 1);
        let command = checkout.0.join(format!("run-{}", started.get()));
        anyhow::ensure!(command.exists(), "a run nobody planned was started");
        Ok(Worker::start(
            start,
            to_chat.clone(),
            move |tree, within, _, sink| {
                let mut folder = tree.to_owned();
                folder.extend(within.components());
                let agent = Agent::start(&command, &[], &folder, None, move |incoming| {
                    sink(run_event(incoming));
                })?;
                Ok((agent, folder))
            },
            plain_view,
        ))
    };
    // A project's tests run as the shell runs them here, in their checkout.
    let test = |start: telmoni::chat::testing::Start| {
        Ok(telmoni::chat::testing::Worker::start(
            start,
            to_chat.clone(),
            plain_tests,
            plain_view,
        ))
    };
    let models = running.models;
    let others = || vec![other_offering("runner", "Runner", SignIn::SignedIn, models)];
    let mut drawn = Acting {
        text: Vec::new(),
        from: 0,
        thens: running.drawn.into(),
        sender: sender.clone(),
    };
    let mut hints = Acting {
        text: Vec::new(),
        from: 0,
        thens: running.beside.into(),
        sender: sender.clone(),
    };
    let (shown, answer) = (std::cell::Cell::new(None), running.answer);
    let mut editor = |question: Option<telmoni::chat::Question>| {
        if question != shown.get()
            && let Some((time, asked)) = question
            && let Some(line) = answer(asked)
        {
            let line = line.to_owned();
            sender.send(Event::Edited(line, Some(time))).unwrap();
        }
        shown.set(question);
    };
    let shows_board = running.board.is_some();
    let (frames, thens) = running
        .board
        .map_or((None, Vec::new()), |(frames, thens)| (Some(frames), thens));
    let mut showing = Showing {
        frames,
        thens: thens.into(),
        sender: sender.clone(),
    };
    let mut board = |frame| showing.show(frame);
    let record = checkout.0.join("chats").join("one.jsonl");
    let recorded = running.recorded.then(|| record.clone());
    let held = run(
        agent,
        &events,
        &mut drawn,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut editor),
            names: None,
            board: match shows_board {
                true => Some(&mut board),
                false => None,
            },
            settle: running.settle,
            colour: false,
        }),
        Place {
            cwd: &work,
            first: "fake",
            agents: vec![
                ("fake".to_owned(), "Fake".to_owned()),
                ("runner".to_owned(), "Runner".to_owned()),
            ],
            others: &others,
            start: &|_, _| anyhow::bail!("no such agent here"),
            review: &|_, _, _| anyhow::bail!("no reviewer here"),
            run: &begin,
            view: &plain_view,
            test: &test,
            runs: recorded
                .as_ref()
                .map(|record| record.with_extension("runs")),
            evaluations: recorded
                .as_ref()
                .map(|_| checkout.0.join("evaluations.jsonl")),
            memories: Some(checkout.0.join("memories.jsonl")),
            files: recorded
                .as_ref()
                .map(|record| (record.with_extension("files"), checkout.environment())),
            record: recorded,
        },
    );
    for (what, left) in [("drawn", &drawn.thens), ("shown", &hints.thens)] {
        let next = left.front().map(|(shown, _)| shown);
        assert!(left.is_empty(), "never {what}: {next:?}");
    }
    showing.done();
    (
        held,
        String::from_utf8(drawn.text).unwrap(),
        String::from_utf8(hints.text).unwrap(),
        std::fs::read_to_string(&record).unwrap_or_default(),
    )
}

/// What a person is told a run can reach, before they say yes to one.
const REACH: &str = "A run works in a copy of this repository of its own, with its whole \
    history. This folder's files are there as they are when it starts, uncommitted changes \
    included, or as they were before the turn going began; the rest of the repository is as \
    the last commit has it. .env-prefixed files and credentials.json are there only as a \
    commit holds them. It is not closed off: it runs as you run it, signed in as you are, and can reach what you can. What it changes in that copy comes here only if you keep it. No chat history is \
    sent.";

/// The rows of `record` that are of a run, or of keeping or discarding
/// one, without when each was written.
fn rows_of_runs(record: &str) -> Vec<serde_json::Value> {
    let of_runs = |row: &serde_json::Value| {
        ["run", "keep", "discard"]
            .iter()
            .any(|key| row.get(key).is_some())
    };
    lines_of_record(record)
        .into_iter()
        .filter(of_runs)
        .collect()
}

/// The models the person's other agent offers in the tests of runs.
const MODELS: [(&str, &str); 2] = [("small", "Small"), ("large", "Large")];

/// `block` as the person is shown it: each line quoted.
fn quoted(block: &str) -> String {
    block.lines().map(|line| format!("  | {line}\n")).collect()
}
