//! A chat held through the library with a stand-in agent: what is sent,
//! what is drawn, and what happens when the agent or the person stops.
//!
//! ⚠ Nothing here sleeps or races: the person's lines are fed either before
//! the chat starts or when a given text has been drawn.

#![cfg(unix)]

mod support;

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

// A whole chat: text streamed in pieces, a command named only by a later
// update with what it printed, a file change, and a second line typed
// during the first turn held and sent after it.
#[test]
fn a_chat_draws_text_commands_and_changes_in_order() {
    let mut steps = opening();
    steps.extend([
        prompt("first"),
        chunk("Hel"),
        chunk("lo"),
        update(
            "tool_call",
            json!({ "toolCallId": "t1", "kind": "execute", "title": "Terminal",
            "status": "pending", "rawInput": {} }),
        ),
        update(
            "tool_call_update",
            json!({ "toolCallId": "t1", "title": "ls",
            "rawInput": { "command": "ls" } }),
        ),
        update(
            "tool_call_update",
            json!({ "toolCallId": "t1", "status": "completed",
            "rawOutput": "a.txt\nb.txt" }),
        ),
        update(
            "tool_call",
            json!({ "toolCallId": "t2", "kind": "edit", "title": "Edit a.txt",
            "status": "completed", "content": [{ "type": "diff", "path": "a.txt",
                "oldText": "old\nsame\n", "newText": "new\nsame\n" }] }),
        ),
        update(
            "tool_call",
            json!({ "toolCallId": "t3", "kind": "execute", "title": "make",
            "status": "failed", "rawInput": { "command": "make" } }),
        ),
        chunk("Done."),
        done(3, "end_turn"),
        prompt("second"),
        chunk("Two\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("first")],
        vec![("Hel", vec![line("second"), Event::InputClosed])],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nHello\n$ ls\n  a.txt\n  b.txt\n· Edit a.txt\n± a.txt\n  - old\n  + new\n\
         $ make\n  (failed)\nDone.\nTwo\n"
    );
}

// A permission request is shown with its answers, asked again after an
// answer that picks none, and answered with the option chosen.
#[test]
fn a_permission_request_waits_for_an_answer() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        permission("p1", "Write notes.txt"),
        answered("p1", "selected", Some("always")),
        chunk("written"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("3) Reject\n", vec![line("maybe")]),
            ("(answer with one of the numbers)\n", vec![line("2")]),
            ("written", vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n? Write notes.txt\n  1) Allow   2) Always allow   3) Reject\n\
         (answer with one of the numbers)\nwritten\n"
    );
}

// An interrupt during a turn cancels it and refuses the permission it was
// waiting on; the turn ends when the agent says so, and a second interrupt
// ends the chat.
#[test]
fn an_interrupt_stops_the_turn_then_the_chat() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        chunk("working"),
        permission("p1", "Run tests"),
        expect_all(&[r#""method":"session/cancel""#, r#""sessionId":"s1""#]),
        answered("p1", "cancelled", None),
        done(3, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("3) Reject\n", vec![Event::Interrupt]),
            ("(stopped)\n", vec![Event::Interrupt]),
        ],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nworking\n? Run tests\n  1) Allow   2) Always allow   3) Reject\n\
         (stopping this turn; interrupt again to end the chat)\n(stopped)\n"
    );
}

// An agent that will not stop its turn does not hold the chat: the second
// interrupt ends it.
#[test]
fn a_second_interrupt_ends_a_chat_whose_agent_will_not_stop() {
    let mut steps = opening();
    steps.extend([prompt("go"), chunk("working"), Step::UntilInputCloses]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("working", vec![Event::Interrupt]),
            ("interrupt again", vec![Event::Interrupt]),
        ],
    );
    held.unwrap();
    assert!(drawn.ends_with("to end the chat)\n"), "{drawn}");
}

// With the person's input already ended, what the agent asks is refused
// unshown; ended while a request is shown, that request is refused. Either
// way the turn finishes.
#[test]
fn input_that_has_ended_refuses_permission_and_the_turn_finishes() {
    let turn = || {
        let mut steps = opening();
        steps.extend([
            prompt("go"),
            chunk("one"),
            permission("p1", "Delete it"),
            answered("p1", "cancelled", None),
            chunk(" two"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        steps
    };
    let (held, drawn) = chat(turn(), vec![line("go"), Event::InputClosed], vec![]);
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\none two\n");

    let (held, drawn) = chat(
        turn(),
        vec![line("go")],
        vec![("3) Reject\n", vec![Event::InputClosed])],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\none\n? Delete it\n  1) Allow   2) Always allow   3) Reject\n two\n"
    );
}

// An agent that dies mid-turn ends the chat with an error, the line closed.
#[test]
fn an_agent_that_dies_ends_the_chat() {
    let mut steps = opening();
    steps.extend([prompt("go"), chunk("half"), Step::Exit(3)]);
    let (held, drawn) = chat(steps, vec![line("go")], vec![]);
    assert_eq!(held.unwrap_err().to_string(), "the agent stopped");
    assert_eq!(drawn, "Fake 1.0\nhalf\n");
}

// A turn the agent refuses, or ends for a reason of its own, is said and
// the chat goes on.
#[test]
fn a_refused_turn_is_said_and_the_chat_goes_on() {
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32603, "message": "usage limit\u{1b}[31m reached" } })),
        prompt("two"),
        chunk("cut"),
        done(4, "max_tokens"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("one"), line("two"), Event::InputClosed],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(the agent could not answer: usage limit[31m reached)\ncut\n\
         (stopped: the model reached its output limit)\n"
    );
}

// An agent that needs a sign-in is named as signed out, and nothing offers
// to sign in for the person.
#[test]
fn an_agent_that_is_signed_out_says_so() {
    let steps = vec![
        expect(r#""method":"initialize""#),
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": 1,
            "authMethods": [{ "id": "chatgpt", "name": "Sign in" }] } }),
        ),
        expect(r#""method":"session/new""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 2,
            "error": { "code": -32000, "message": "Authentication required" } })),
        Step::UntilInputCloses,
    ];
    let (held, drawn) = chat(steps, vec![line("go")], vec![]);
    assert_eq!(
        held.unwrap_err().to_string(),
        "the agent is not signed in: sign in with the agent's own program, then start the chat again"
    );
    assert_eq!(drawn, "");
}

// An agent on another version of the protocol is refused before a session.
#[test]
fn another_version_of_the_protocol_is_refused() {
    let steps = vec![
        expect(r#""protocolVersion":1"#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": 2 } })),
        Step::UntilInputCloses,
    ];
    let (held, _) = chat(steps, vec![], vec![]);
    assert_eq!(
        held.unwrap_err().to_string(),
        "the agent refused initialize: Invalid request: required ACP protocol version 1 but peer \
         negotiated 2; use a matching implementation for the negotiated protocol version"
    );
}

// What the chat does not know is skipped or refused, and never drawn: the
// account an agent is signed in to, a request for a file, a line that is no
// message, an update of a kind it has no drawing for.
#[test]
fn what_the_chat_does_not_know_is_refused_or_skipped() {
    let steps = vec![
        expect_all(&[
            r#""readTextFile":false"#,
            r#""writeTextFile":false"#,
            r#""terminal":false"#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": 1 } })),
        expect_all(&[
            r#""method":"session/new""#,
            r#""cwd":"/"#,
            r#""mcpServers":[]"#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "method": "auth/status_update",
            "params": { "state": "authenticated", "accounts": [{ "email": "person@example.com" }] } })),
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": 9, "method": "fs/read_text_file", "params": {} }),
        ),
        expect_all(&[r#""code":-32601"#, r#""id":9"#]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "s1" } })),
        prompt("go"),
        Step::Send(json!({ "jsonrpc": "2.0", "method": "_auth/status_update",
            "params": { "authStatus": { "account": { "email": "person@example.com" } } } })),
        Step::Raw("not a message"),
        update("usage_update", json!({ "used": 5, "size": 10 })),
        update(
            "agent_thought_chunk",
            json!({ "content": { "type": "text", "text": "hm" } }),
        ),
        chunk("fine"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ];
    let (held, drawn) = chat(steps, vec![line("go"), Event::InputClosed], vec![]);
    held.unwrap();
    assert_eq!(drawn, "Agent\nfine\n");
}

// Stopping an agent ends what it started too: a child it left running in
// its process group is gone when `stop` returns, so the FIFO it held reads
// as ended.
#[test]
fn stopping_an_agent_ends_what_it_started() {
    proves_stopped(|held_open| Step::HoldOpen(held_open.to_owned()));
}

/// Starts a stand-in whose child, started by `holding`, holds the FIFO it is
/// given open, then stops the agent: the FIFO's end, read, proves the child
/// was ended, since nothing else ends it.
fn proves_stopped(holding: impl Fn(&std::path::Path) -> Step) {
    let dir = scratch();
    let held_open = dir.join("held");
    support::fifo(&held_open);
    let mut steps = opening();
    steps.extend([holding(&held_open), Step::UntilInputCloses]);
    let script = dir.join("agent");
    plant_agent(&script, &steps);
    let (sender, events) = channel();
    let mut agent = Agent::start(&script, &[], &dir, None, move |message: Incoming| {
        let _ = sender.send(message);
    })
    .unwrap();
    agent.request(acp::initialize()).unwrap();
    agent.request(acp::new_session(&dir)).unwrap();
    // Opening it returns once the child holds the other end.
    let mut reader = std::fs::File::open(&held_open).unwrap();
    assert!(matches!(
        events.recv().unwrap(),
        Incoming::Response { id: 1, .. }
    ));
    agent.stop();
    let mut rest = Vec::new();
    std::io::Read::read_to_end(&mut reader, &mut rest).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

// At a terminal the prompt is shown once for each line it asks for, however
// much the agent sends while it waits, and a line typed during a turn is
// said to be held, then sent when the turn ends.
#[test]
fn the_prompt_is_shown_once_a_line_and_a_line_typed_mid_turn_is_held() {
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        chunk("first"),
        done(3, "end_turn"),
        update("usage_update", json!({ "used": 5, "size": 10 })),
        chunk("late"),
        prompt("two"),
        chunk("second"),
        // The turn stays open until the interrupt that follows the held line.
        expect(r#""method":"session/cancel""#),
        done(4, "cancelled"),
        prompt("three"),
        chunk("third"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints) = chat_at_a_terminal(
        steps,
        vec![],
        vec![
            ("Fake 1.0\n", vec![line("one")]),
            ("late", vec![line(""), line("two")]),
            (
                "second",
                vec![line("three"), Event::Interrupt, Event::InputClosed],
            ),
        ],
        Some(vec![]),
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nfirst\nlate\nsecond\n\
         (stopping this turn; interrupt again to end the chat)\n(stopped)\nthird\n"
    );
    assert_eq!(hints, "> > > (held until this turn ends)\n");
}

// An agent that dies while something it started still holds its output is
// noticed all the same, and what it had said is drawn first.
#[test]
fn an_agent_that_dies_is_noticed_though_its_child_holds_its_output() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        chunk("half"),
        shell("(while :; do /bin/sleep 3600; done) &"),
        Step::Exit(3),
    ]);
    let (held, drawn) = chat(steps, vec![line("go")], vec![]);
    assert_eq!(held.unwrap_err().to_string(), "the agent stopped");
    assert_eq!(drawn, "Fake 1.0\nhalf\n");
}

// An agent whose output ends while it runs on can say no more, and the chat
// ends as it does when the agent dies.
#[test]
fn an_agent_that_closes_its_output_ends_the_chat() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        chunk("half"),
        shell("exec 1>&-"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(steps, vec![line("go")], vec![]);
    assert_eq!(held.unwrap_err().to_string(), "the agent stopped");
    assert_eq!(drawn, "Fake 1.0\nhalf\n");
}

// A line from the agent that is not text is skipped, and the chat goes on.
#[test]
fn a_line_that_is_not_text_is_skipped() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell(r"printf '\377\376\n'"),
        chunk("fine"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(steps, vec![line("go"), Event::InputClosed], vec![]);
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\nfine\n");
}

// A permission request is named by the command it would run, known from the
// tool call it is about when the request itself carries only a bare title;
// one that offers no answer is refused and said; and one still waiting when
// the agent ends the turn is refused.
#[test]
fn a_permission_request_names_its_command_and_is_never_left_unanswered() {
    let asked = |id: &str, options: serde_json::Value| {
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": { "sessionId": "s1", "toolCall": { "toolCallId": "t1", "title": "Terminal" },
                "options": options } }),
        )
    };
    let allow = json!([{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]);
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        update(
            "tool_call",
            json!({ "toolCallId": "t1", "kind": "execute", "title": "Terminal",
                "status": "pending", "rawInput": { "command": "rm -rf build" } }),
        ),
        asked("p1", json!([])),
        answered("p1", "cancelled", None),
        asked("p2", allow.clone()),
        answered("p2", "selected", Some("allow")),
        asked("p3", allow),
        done(3, "end_turn"),
        // Only the turn's end can have refused it: the input is still open.
        answered("p3", "cancelled", None),
        chunk("after"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("1) Allow\n", vec![line("y")]),
            ("after", vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n$ rm -rf build\n\
         (the agent asked permission and offered no answer: refused)\n\
         ? $ rm -rf build\n  1) Allow\n? $ rm -rf build\n  1) Allow\nafter\n"
    );
}

// At a terminal a permission request and its answer are shown beside the
// chat, where they are seen though the chat itself goes to a file.
#[test]
fn at_a_terminal_a_permission_request_is_shown_beside_the_chat() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        chunk("one"),
        permission("p1", "Write notes.txt"),
        answered("p1", "selected", Some("reject")),
        chunk("two"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints) = chat_at_a_terminal(
        steps,
        vec![line("go")],
        vec![("two", vec![Event::InputClosed])],
        Some(vec![
            ("3) Reject\n", vec![line("maybe")]),
            ("(answer with one of the numbers)\n", vec![line("3")]),
        ]),
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\none\ntwo\n");
    assert!(
        hints.starts_with(
            "? Write notes.txt\n  1) Allow   2) Always allow   3) Reject\n\
             (answer with one of the numbers)\n"
        ),
        "{hints}"
    );
}

// A child the agent started that will not end when asked is made to: `stop`
// returns once its whole group is gone, so the FIFO it held reads as ended.
#[test]
fn stopping_an_agent_ends_a_child_that_ignores_being_asked() {
    proves_stopped(|held_open| {
        shell(&format!(
            "(trap '' TERM; exec 3>'{}'; while :; do /bin/sleep 3600; done) &",
            held_open.display()
        ))
    });
}

// At a terminal, a line that arrives before a permission request has been
// on the screen long enough to read is not taken as its answer.
#[test]
fn a_line_typed_before_a_request_could_be_read_does_not_answer_it() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        permission("p1", "Delete everything"),
        answered("p1", "cancelled", None),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, hints) = chat_at_a_terminal_settling(
        steps,
        vec![line("go")],
        vec![],
        Some(vec![
            ("3) Reject\n", vec![line("y")]),
            ("answer it again)\n", vec![Event::InputClosed]),
        ]),
        Duration::from_secs(3600),
    );
    held.unwrap();
    assert!(
        hints.contains("3) Reject\n(typed before the question could be read: answer it again)\n"),
        "{hints}"
    );
}

// `/model` shows this agent's models, the chosen one marked, and a number or
// an id picks one: the agent is asked through the session option that holds
// them, nothing else is sent until it answers, and the chat says which model
// answers from then on.
#[test]
fn the_model_list_is_shown_and_a_model_picked() {
    let models = [("alpha", "Alpha"), ("beta", "Beta 2"), ("gamma", "gamma")];
    let mut steps = opening_offering(offering("alpha", &models));
    steps.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""sessionId":"s1""#,
            r#""configId":"model""#,
            r#""value":"beta""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("beta", &models) } })),
        prompt("go"),
        chunk("from beta"),
        done(4, "end_turn"),
        expect_all(&[r#""configId":"model""#, r#""value":"gamma""#]),
        // It agrees and says no more: the model is the one asked for.
        Step::Send(json!({ "jsonrpc": "2.0", "id": 5, "result": { "configOptions": [] } })),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/model"),
            line("/model 2"),
            line("go"),
            line(" /model  gamma "),
            line("/model"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         Fake\n* 1) Alpha  (alpha)\n  2) Beta 2  (beta)\n  3) gamma\n\
         /model <number> changes the model.\n\
         (model: Beta 2)\nfrom beta\n(model: gamma)\n\
         Fake\n  1) Alpha  (alpha)\n  2) Beta 2  (beta)\n* 3) gamma\n\
         /model <number> changes the model.\n"
    );
}

// A pick that names no model changes nothing and says so, as does one for
// the model already chosen; an agent that offers no choice says that. A line
// that names no agent or model is not sent, unless it starts with one of the
// agent's own commands, which goes to it as typed.
#[test]
fn a_pick_that_names_no_model_changes_nothing() {
    let mut steps = opening_offering(offering("alpha", &[("alpha", "Alpha"), ("beta", "Beta")]));
    steps.extend([
        update(
            "available_commands_update",
            json!({ "availableCommands": [{ "name": "compact", "description": "x" }] }),
        ),
        // Drawn once the commands are known, and the lines follow it.
        chunk("ready"),
        prompt("/compact now"),
        chunk("ok"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![],
        vec![(
            "ready",
            vec![
                line("/model 3"),
                line("/model 0"),
                line("/model Delta"),
                line("/model alpha"),
                line("/models please"),
                line("/compact now"),
                Event::InputClosed,
            ],
        )],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nready\n(no model `3` here: /model lists them)\n\
         (no model `0` here: /model lists them)\n\
         (no agent or model is called `Delta`: /model lists them; nothing was sent)\n\
         (already on Alpha)\n\
         (no agent or model is called `models`: /model lists them; nothing was sent)\nok\n"
    );

    let mut steps = opening();
    steps.extend([
        prompt("go"),
        chunk("ok"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/model"),
            line("/model 1"),
            line("go"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nFake offers no choice of model.\n(this agent offers no choice of model)\nok\n"
    );
}

// A change the agent refuses is said, as is one it answers by keeping the
// model it had; a model the agent changes by itself is said, and said once
// when its answer to a change follows its own word of it.
#[test]
fn a_change_of_model_is_said_as_the_agent_answers_it() {
    let models = [("alpha", "Alpha"), ("beta", "Beta")];
    let says = |current: &str| {
        update(
            "config_option_update",
            json!({ "configOptions": offering(current, &models) }),
        )
    };
    let mut steps = opening_offering(offering("alpha", &models));
    steps.extend([
        expect(r#""value":"beta""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32602, "message": "no such\u{1b}[31m model" } })),
        expect(r#""value":"beta""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 4,
            "result": { "configOptions": offering("alpha", &models) } })),
        expect(r#""value":"beta""#),
        says("beta"),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 5,
            "result": { "configOptions": offering("beta", &models) } })),
        prompt("go"),
        says("alpha"),
        chunk("back on alpha"),
        done(6, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/model beta"),
            line("/model beta"),
            line("/model beta"),
            line("go"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(the agent did not change the model: no such[31m model)\n\
         (the agent kept the model Alpha)\n(model: Beta)\n(model: Alpha)\nback on alpha\n"
    );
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

// The model list shows the person's other agents under this one's: one not
// signed in with the step that fixes it, one that does not say, one that
// could not be asked, and one that is ready with how to chat with it. At a
// terminal that takes colour, the models of one that is not ready are
// dimmed. A pick of the model of one that is signed out changes nothing
// and says why.
#[test]
fn the_model_list_shows_the_other_agents_and_dims_what_cannot_be_used() {
    let others = || {
        vec![
            other("codex-acp", "Codex", SignIn::SignedOut, Some("sol")),
            other("mine", "mine", SignIn::SignedOut, None),
            other("quiet", "Quiet\u{1b}[2J", SignIn::Unknown, Some("q")),
            other("local", "Local", SignIn::NotNeeded, Some("l1")),
            Other {
                id: "gone".to_owned(),
                name: "gone".to_owned(),
                said: Err("it is no longer found on this machine".to_owned()),
                sign_in_with: None,
            },
        ]
    };
    let listed = |colour: bool| {
        let mut steps = opening_offering(offering("alpha", &[("alpha", "Alpha")]));
        steps.push(Step::UntilInputCloses);
        let (held, drawn, hints) = chat_with_others(
            steps,
            vec![line("/model"), line("/model sol"), Event::InputClosed],
            vec![],
            Some(vec![]),
            (Duration::ZERO, colour),
            &others,
        );
        held.unwrap();
        assert_eq!(drawn, "Fake 1.0\n");
        hints
    };
    let plain = "Fake\n* 1) Alpha  (alpha)\n/model <number> changes the model.\n\
         Sign in to Codex to use these: codex login\n    SOL  (sol)\n\
         Sign in to mine to use these, with the agent's own program\n\
         Quiet[2J does not say whether it is signed in: /quiet tries it\n    Q  (q)\n\
         Local is ready: /local moves the chat to it\n    L1  (l1)\n\
         gone could not be asked: it is no longer found on this machine\n\
         (Sign in to Codex to use these: codex login; nothing was sent)\n";
    assert_eq!(listed(false), plain);
    let dimmed = plain
        .replace("    SOL  (sol)", "\u{1b}[2m    SOL  (sol)\u{1b}[22m")
        .replace("    Q  (q)", "\u{1b}[2m    Q  (q)\u{1b}[22m");
    assert_eq!(listed(true), dimmed);
}

// At a terminal, a turn whose agent says what it used is followed by its
// tokens, the chat's so far, and the plan's limit as the agent last reported
// it; a turn it says nothing of is followed by nothing, and with no terminal
// nothing is added to the chat.
#[test]
fn a_turn_is_followed_by_what_the_agent_says_it_used() {
    // Half an hour clear of the hour either side, so the wait cannot tip it.
    let resets = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 50 * 3600
        + 1800;
    let ended = |id: u64, usage: serde_json::Value| {
        Step::Send(json!({ "jsonrpc": "2.0", "id": id,
            "result": { "stopReason": "end_turn", "usage": usage } }))
    };
    let steps = || {
        let mut steps = opening();
        steps.extend([
            prompt("one"),
            chunk("first"),
            ended(
                3,
                json!({ "totalTokens": 17202, "inputTokens": 3501, "outputTokens": 5,
                    "cachedReadTokens": 13696, "cachedWriteTokens": 0 }),
            ),
            prompt("two"),
            update(
                "usage_update",
                json!({ "used": 5, "size": 10, "_meta": { "_claude/rateLimit": {
                    "status": "allowed", "rateLimitType": "seven_day",
                    "unifiedWindows": { "seven_day": { "utilization": 0.11, "resetsAt": resets } },
                } } }),
            ),
            chunk("second"),
            ended(
                4,
                json!({ "totalTokens": 999, "inputTokens": 990, "outputTokens": 9 }),
            ),
            prompt("three"),
            chunk("third"),
            done(5, "end_turn"),
            Step::UntilInputCloses,
        ]);
        steps
    };
    let typed = || vec![line("one"), line("two"), line("three"), Event::InputClosed];
    let (held, drawn, hints) = chat_at_a_terminal(steps(), typed(), vec![], Some(vec![]));
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\nfirst\nsecond\nthird\n");
    assert_eq!(
        hints,
        "(17.2k tokens: 3.5k in, 5 out, 13.7k cached · 17.2k this chat)\n\
         (999 tokens: 990 in, 9 out · 18.2k this chat · \
         plan: 11% of the seven day limit, resets in 2d 2h)\n"
    );
    let (held, drawn) = chat(steps(), typed(), vec![]);
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\nfirst\nsecond\nthird\n");
}

/// Long enough that a test waiting on it has plainly hung.
const PATIENT: Patience = Patience {
    answers: Duration::from_secs(60),
    sign_in: Duration::from_secs(60),
};

/// Asks a stand-in playing `steps` what it can do, in a folder of its own.
fn ask_stand_in(steps: &[Step], patience: Patience) -> anyhow::Result<Said> {
    let dir = scratch();
    let script = dir.join("agent");
    plant_agent(&script, steps);
    let said = ask(&script, &[], &dir, None, patience);
    let _ = std::fs::remove_dir_all(&dir);
    said
}

// An agent asked what it can do says its version, whether it is signed in,
// and the models and modes a session would start with, its models in groups
// or not; no session is opened, and the account it names is not kept.
#[test]
fn an_agent_is_asked_what_it_can_do() {
    let grouped = json!([{ "id": "m", "name": "Model", "category": "model", "type": "select",
        "currentValue": "b", "options": [
            { "group": "fast", "name": "Fast", "options": [{ "value": "a", "name": "A" }] },
            { "group": "deep", "name": "Deep",
              "options": [{ "value": "b", "name": "B" }, { "value": "c", "name": "C" }] },
        ] }]);
    let choice = |id: &str, name: &str| Choice {
        id: id.to_owned(),
        name: name.to_owned(),
        about: None,
    };
    let said = ask_stand_in(&asked("authenticated", grouped), PATIENT).unwrap();
    assert_eq!(
        said,
        Said {
            version: Some("1.0".to_owned()),
            sign_in: SignIn::SignedIn,
            models: Some(Offer {
                current: "b".to_owned(),
                choices: vec![choice("a", "A"), choice("b", "B"), choice("c", "C")],
            }),
            modes: Some(Offer {
                current: "ask".to_owned(),
                choices: vec![choice("ask", "Ask first"), choice("auto", "Auto")],
            }),
        }
    );
    assert!(!format!("{said:?}").contains("example.com"), "{said:?}");

    let local = ask_stand_in(
        &asked("not_required", offering("x", &[("x", "X")])),
        PATIENT,
    );
    assert_eq!(local.unwrap().sign_in, SignIn::NotNeeded);
}

// An agent still finding out answers "unknown" and says a moment later: its
// later word is kept. One that never says stays unknown, never signed in;
// and one that refuses a session's options for want of a sign-in is signed
// out.
#[test]
fn an_agents_sign_in_is_what_it_last_said() {
    let mut later = asked("unknown", offering("alpha", &[("alpha", "Alpha")]));
    later.pop();
    later.extend([
        Step::Send(json!({ "jsonrpc": "2.0", "method": "auth/status_update",
            "params": { "state": "unauthenticated",
                "accounts": [{ "email": "person@example.com" }] } })),
        Step::UntilInputCloses,
    ]);
    let said = ask_stand_in(&later, PATIENT).unwrap();
    assert_eq!(said.sign_in, SignIn::SignedOut);
    assert_eq!(said.models.unwrap().current, "alpha");

    let never = Patience {
        sign_in: Duration::ZERO,
        ..PATIENT
    };
    for state in ["unknown", "a state of its own"] {
        let said = ask_stand_in(&asked(state, serde_json::Value::Null), never).unwrap();
        assert_eq!(
            (said.sign_in, said.models),
            (SignIn::Unknown, None),
            "{state}"
        );
    }

    let mut refused = asked("unknown", serde_json::Value::Null);
    refused.truncate(5);
    refused.extend([
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32000, "message": "Authentication required" } })),
        Step::UntilInputCloses,
    ]);
    let said = ask_stand_in(&refused, PATIENT).unwrap();
    assert_eq!((said.sign_in, said.models), (SignIn::SignedOut, None));
}

// An agent is asked only what it says it answers: one that names neither
// question hears neither, and its sign-in, models and modes stay unknown.
#[test]
fn an_agent_is_asked_only_what_it_says_it_answers() {
    let dir = scratch();
    let script = dir.join("agent");
    plant_agent(
        &script,
        &[
            expect(r#""method":"initialize""#),
            Step::Send(
                json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": 1,
                "agentCapabilities": { "auth": { "logout": {} },
                    "sessionCapabilities": { "list": {}, "options": null } } } }),
            ),
            shell("if IFS= read -r line; then echo heard > heard; fi"),
        ],
    );
    let said = ask(&script, &[], &dir, None, PATIENT).unwrap();
    assert_eq!(
        said,
        Said {
            version: None,
            sign_in: SignIn::Unknown,
            models: None,
            modes: None,
        }
    );
    assert!(!dir.join("heard").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// An agent that cannot be asked says why: one that stops, one that does not
// answer in time, one on another version of the protocol, and a command
// that runs nothing.
#[test]
fn an_agent_that_cannot_be_asked_says_why() {
    let stopped = ask_stand_in(&[Step::Exit(3)], PATIENT).unwrap_err();
    assert_eq!(stopped.to_string(), "the agent stopped before it answered");

    let at_once = Patience {
        answers: Duration::ZERO,
        ..PATIENT
    };
    let silent = ask_stand_in(&[Step::UntilInputCloses], at_once).unwrap_err();
    assert_eq!(
        silent.to_string(),
        "the agent did not answer initialize in 0 seconds"
    );

    let other = ask_stand_in(
        &[
            expect(r#""method":"initialize""#),
            Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": 2 } })),
            Step::UntilInputCloses,
        ],
        PATIENT,
    )
    .unwrap_err();
    assert_eq!(
        other.to_string(),
        "the agent refused initialize: Invalid request: required ACP protocol version 1 but peer \
         negotiated 2; use a matching implementation for the negotiated protocol version"
    );

    let dir = scratch();
    let missing = ask(&dir.join("nothing"), &[], &dir, None, PATIENT).unwrap_err();
    assert!(missing.to_string().starts_with("starting /"), "{missing}");
    let _ = std::fs::remove_dir_all(&dir);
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

// A line that names another agent starts it, shows what it would be sent to
// catch up, and on a yes sends that and the message; the chat says who works
// now. Going back to the first agent sends it what it missed without asking
// again, and the record keeps every turn signed, in a file its owner alone
// can read.
#[test]
fn the_chat_moves_to_another_agent_with_what_it_missed() {
    let models = [("alpha", "Alpha"), ("beta", "Beta")];
    let mut first = opening_offering(offering("alpha", &models));
    first.extend([
        prompt("fix the bug"),
        update(
            "tool_call",
            json!({ "toolCallId": "t1", "title": "Edit", "kind": "edit", "status": "completed",
                "content": [{ "type": "diff", "path": "src/a.rs", "oldText": "a", "newText": "b" }] }),
        ),
        chunk("done fixing"),
        done(3, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            "The developer, to Other: review it",
            r"Other answered, in full:\nlooks fine",
            r#""text":"back to you""#,
        ]),
        chunk("ok"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            r"The developer's opening message:\nfix the bug",
            "An agent's proposal needs the developer's agreement",
            "Files the agents reported changing during this chat:",
            r"Fake · Alpha answered, in full:\ndone fixing",
            "src/a.rs (by Fake · Alpha)",
            "one.jsonl",
            r#""text":"review it""#,
        ]),
        chunk("looks fine"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &Vec::new,
        recorded: true,
    };
    let (held, drawn, _, record) = chat_among(
        first,
        among,
        vec![
            line("fix the bug"),
            line("/other = review it"),
            line("yes"),
            line("/fake back to you"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    let drawn = counted(&drawn);
    let start = "Fake 1.0\n· Edit\n± src/a.rs\n  - a\n  + b\ndone fixing\n(starting Other)\n\
         Before your message, Other would be sent this to catch it up:\n";
    assert!(drawn.starts_with(start), "{drawn}");
    let end = "? Send it to Other? yes sends it with your message; no sends nothing, and Fake · Alpha stays\n\
         (now Other; sent N characters to catch it up)\nlooks fine\n\
         (now Fake · Alpha; sent N characters to catch it up)\nok\n";
    assert!(drawn.ends_with(end), "{drawn}");
    assert!(
        drawn.contains("  | The developer's opening message:\n  | fix the bug\n"),
        "{drawn}"
    );

    let record = lines_of_record(&record);
    let kept: Vec<&serde_json::Value> = record
        .iter()
        .filter(|line| line.get("by").is_some())
        .collect();
    assert_eq!(
        kept,
        [
            &json!({ "by": "developer", "to": "fake", "text": "fix the bug" }),
            &json!({ "by": "fake", "signed": "Fake · Alpha", "text": "done fixing",
                "files": ["src/a.rs"], "stopped": "end_turn" }),
            &json!({ "by": "developer", "to": "other-acp", "text": "review it" }),
            &json!({ "by": "other-acp", "signed": "Other", "text": "looks fine",
                "files": [], "stopped": "end_turn" }),
            &json!({ "by": "developer", "to": "fake", "text": "back to you" }),
            &json!({ "by": "fake", "signed": "Fake · Alpha", "text": "ok",
                "files": [], "stopped": "end_turn" }),
        ]
    );
    assert!(
        record
            .iter()
            .any(|line| line.get("approved") == Some(&json!("other-acp")))
    );
    let hand_overs = record
        .iter()
        .filter(|line| line.get("handOver").is_some())
        .count();
    assert_eq!(hand_overs, 2);
}

// A hand-over the person says no to sends nothing and leaves the first agent
// working; `/brief` shows what an agent would be sent before it is started;
// and an agent that cannot be started is said to be, the first one staying.
#[test]
fn a_hand_over_refused_or_an_agent_that_fails_leaves_the_chat_where_it_was() {
    let mut first = opening();
    first.extend([
        prompt("plan it"),
        chunk("a plan"),
        done(3, "end_turn"),
        prompt("go on"),
        chunk("going"),
        done(4, "end_turn"),
        prompt("still here"),
        chunk("yes"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut quiet = opening_as("Other", serde_json::Value::Null);
    quiet.push(Step::UntilInputCloses);
    let among = Among {
        seconds: vec![
            ("other-acp", "Other", quiet),
            ("broken-acp", "Broken", vec![Step::Exit(3)]),
        ],
        others: &Vec::new,
        recorded: true,
    };
    let (held, drawn, _, record) = chat_among(
        first,
        among,
        vec![
            line("plan it"),
            line("/brief other"),
            line("/other review it"),
            line("maybe"),
            line("no"),
            line("go on"),
            line("/broken hello"),
            line("still here"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(
        drawn.starts_with("Fake 1.0\na plan\nOther would be sent:\n  | (From Telmoni"),
        "{drawn}"
    );
    assert!(
        drawn.contains(
            "(answer yes or no)\n(nothing was sent; still Fake)\ngoing\n(starting Broken)\n\
             (Broken could not be started: the agent stopped before it began; still Fake)\nyes\n"
        ),
        "{drawn}"
    );
    assert!(!record.contains(r#""to":"other-acp""#), "{record}");
    assert!(!record.contains("handOver"), "{record}");
}

// A line can name another agent's model: the agent is started, the model
// chosen in its session, and then the message sent, with no hand-over when
// nothing has happened yet. A name two agents'
// models share sends nothing and says how to name each; `agent/model`
// names one.
#[test]
fn naming_another_agents_model_starts_it_on_that_model() {
    let models = [("alpha", "Alpha")];
    let mut first = opening_offering(offering("alpha", &models));
    first.push(Step::UntilInputCloses);
    let theirs = [("delta", "Delta"), ("gamma", "Gamma 2"), ("alpha", "Alpha")];
    let mut second = opening_as("Other", offering("delta", &theirs));
    second.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"gamma""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("gamma", &theirs) } })),
        expect_all(&[r#""method":"session/prompt""#, r#""text":"hi""#]),
        chunk("hello"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let others = || {
        vec![other_offering(
            "other-acp",
            "Other",
            SignIn::SignedIn,
            &theirs,
        )]
    };
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &others,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![
            line("/gamma-2 hi"),
            line("/alpha"),
            line("/fake/alpha"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    // Nothing had happened yet, so there was nothing to catch it up on.
    assert_eq!(
        drawn,
        "Fake 1.0\n(starting Other)\n(now Other · Gamma 2)\nhello\n\
         (`alpha` could be /fake/alpha or /other/alpha: name one of them; nothing was sent)\n\
         (now Fake · Alpha; what it missed goes with your next message)\n"
    );
}

// An agent whose model is changed while another works keeps its place
// among the agents in the chat, which are listed in the order they started.
#[test]
fn an_agent_keeps_its_place_when_its_model_is_changed_from_another() {
    let mut first = opening_offering(offering("alpha", &[("alpha", "Alpha")]));
    first.push(Step::UntilInputCloses);
    let theirs = [("delta", "Delta"), ("gamma", "Gamma 2")];
    let mut second = opening_as("Other", offering("delta", &theirs));
    second.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"gamma""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("gamma", &theirs) } })),
        Step::UntilInputCloses,
    ]);
    let mut third = opening_as("Third", offering("beta", &[("beta", "Beta")]));
    third.push(Step::UntilInputCloses);
    let others = || {
        vec![
            other_offering("other-acp", "Other", SignIn::SignedIn, &theirs),
            other_offering("third-acp", "Third", SignIn::SignedIn, &[("beta", "Beta")]),
        ]
    };
    let among = Among {
        seconds: vec![
            ("other-acp", "Other", second),
            ("third-acp", "Third", third),
        ],
        others: &others,
        recorded: false,
    };
    let (held, drawn, hints, _) = chat_among(
        first,
        among,
        vec![
            line("/other"),
            line("/third"),
            line("/fake"),
            line("/other/gamma"),
            line("/fake"),
            line("/model"),
            Event::InputClosed,
        ],
        vec![],
        Some(vec![]),
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(drawn.contains("(now Other · Gamma 2; "), "{drawn}");
    let other = hints
        .find("Other is in this chat: /other moves to it")
        .unwrap();
    let third = hints
        .find("Third is in this chat: /third moves to it")
        .unwrap();
    assert!(other < third, "{hints}");
}

// An agent moved to whose first turn fails leaves the chat with the agent
// that worked before, which the next line goes to, with how the turn ended.
#[test]
fn a_first_turn_that_fails_goes_back_to_the_agent_before() {
    let mut first = opening();
    first.extend([
        expect_all(&[
            "The developer, to Other: try it",
            r"Other answered, in full:\n(its turn ended: error: over its limit)",
            "This chat has no saved record to consult",
            r#""text":"then you""#,
        ]),
        chunk("still here"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect(r#""text":"try it""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32603, "message": "over its limit" } })),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![line("/other try it"), line("then you"), Event::InputClosed],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert_eq!(
        counted(&drawn),
        "Fake 1.0\n(starting Other)\n(now Other)\n\
         (the agent could not answer: over its limit)\n\
         (back to Fake: Other's first turn failed)\n\
         (Fake was sent N characters to catch it up)\nstill here\n"
    );
}

// A message given with a model the agent will not change to is not sent at
// all: never to a model the person did not name.
#[test]
fn a_message_for_a_model_the_agent_refuses_is_not_sent() {
    let models = [("alpha", "Alpha"), ("beta", "Beta")];
    let mut steps = opening_offering(offering("alpha", &models));
    steps.extend([
        expect(r#""value":"beta""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32602, "message": "not now" } })),
        prompt("plain"),
        chunk("on alpha"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("/beta = go"), line("plain"), Event::InputClosed],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(the agent did not change the model: not now)\n\
         (your message was not sent: the model you named is not the one in use)\non alpha\n"
    );
}

#[test]
fn help_is_local_and_the_next_message_reaches_the_agent() {
    let mut steps = opening();
    steps.extend([
        prompt("continue"),
        chunk("still here"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line(" /help "), line("continue"), Event::InputClosed],
        vec![],
    );
    held.unwrap();
    let listed = [
        "/model",
        "/brief <name>",
        "/remember <fact>",
        "/memory retire <number>",
    ];
    for text in listed.into_iter().chain(["Ctrl-C", "Ctrl-D", "still here"]) {
        assert!(drawn.contains(text), "{drawn}");
    }
}

#[test]
fn reviews_require_fresh_approval_and_run_beside_the_writer() {
    use telmoni::chat::reviews::Worker;
    let dir = scratch();
    let finished = dir.join("review-finished");
    let release = dir.join("release-review");
    support::fifo(&finished);
    support::fifo(&release);
    let mut writer = opening();
    writer.extend([
        prompt("write"),
        chunk("working on source\n"),
        expect(r#""method":"session/cancel""#),
        done(3, "cancelled"),
        expect_all(&[
            r#""text":"still writing""#,
            "review #1 answered, beginning:",
            "Review question: check the change",
            "review #2 answered, in full:",
        ]),
        shell(r#"case "$line" in *"Fake answered, in full:"*) exit 11;; esac"#),
        chunk("same session"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("writer"), &writer);
    let mut review = opening_offering(offering("small", &[("small", "Small")]));
    review.extend([
        prompt("check the change"),
        Step::Send(
            json!({"jsonrpc":"2.0","id":90,"method":"session/request_permission","params":{
                "sessionId":"s1","toolCall":{"toolCallId":"t1"},"options":[]}}),
        ),
        expect_all(&[r#""id":90"#, r#""outcome":"cancelled""#]),
        chunk("a finding"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    review.push(shell(
        "printf done > review-finished; read -r ok < release-review",
    ));
    plant_agent(&dir.join("review"), &review);
    let mut busy = opening();
    busy.extend([prompt("keep looking"), Step::UntilInputCloses]);
    plant_agent(&dir.join("busy"), &busy);
    let (tx, rx) = channel();
    let stopping = {
        let tx = tx.clone();
        std::thread::spawn(move || {
            assert_eq!(std::fs::read(finished).unwrap(), b"done");
            tx.send(line("/stop 1")).unwrap();
            std::fs::write(release, b"go\n").unwrap();
        })
    };
    let agent = Agent::start(&dir.join("writer"), &[], &dir, None, {
        let tx = tx.clone();
        move |msg| {
            let _ = tx.send(Event::Agent(0, msg));
        }
    })
    .unwrap();
    tx.send(line("write")).unwrap();
    let mut main = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [
            (
                "working on source",
                vec![line("/ask reviewer check the change")],
            ),
            ("a finding", vec![line("/ask reviewer keep looking")]),
            ("review #2 · stopped", vec![Event::Interrupt]),
            ("(stopped)", vec![line("still writing"), Event::InputClosed]),
        ]
        .into(),
    };
    let mut hints = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [(
            "review #2 · reviewer · model unreported",
            vec![line("/runs"), line("/stop 2")],
        )]
        .into(),
    };
    let shown = std::cell::Cell::new(None);
    let mut approve = |prompt: Option<telmoni::chat::Question>| {
        if prompt != shown.get()
            && let Some((time, "yes or no? ")) = prompt
        {
            tx.send(Event::Edited("no".into(), None)).unwrap();
            tx.send(Event::Edited("yes".into(), Some(time))).unwrap();
        }
        shown.set(prompt);
    };
    let launch = |id: &str, number, question: String| {
        assert!(shown.get().is_none(), "the editor still expects approval");
        assert_eq!(id, "reviewer");
        let cwd = dir.clone();
        let command = cwd.join(if number == 1 { "review" } else { "busy" });
        Ok(Worker::start(
            number,
            question,
            tx.clone(),
            move |_, sink| Ok((Agent::start(&command, &[], &cwd, None, sink)?, cwd)),
        ))
    };
    let record = dir.join("chat.jsonl");
    run(
        agent,
        &rx,
        &mut main,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut approve),
            names: None,
            board: None,
            settle: Duration::ZERO,
            colour: false,
        }),
        Place {
            cwd: &dir,
            first: "writer",
            agents: vec![("reviewer".into(), "Reviewer".into())],
            others: &Vec::new,
            start: &|_, _| anyhow::bail!("unexpected handoff"),
            review: &launch,
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: None,
            record: Some(record.clone()),
            files: None,
        },
    )
    .unwrap();
    let hints = String::from_utf8(hints.text).unwrap();
    assert!(hints.contains("Writer · Fake · working  write"), "{hints}");
    assert!(
        hints.contains("#2 · reviewer · model unreported · working  keep looking"),
        "{hints}"
    );
    let output = String::from_utf8(main.text).unwrap();
    assert!(
        output.contains("  | a finding\n[Writer · Fake]"),
        "{output}"
    );
    stopping.join().unwrap();
    assert!(hints.contains("(stopping review 1)"), "{hints}");
    assert!(
        output.contains("[reviewer · Small · review #1 · finished]"),
        "{output}"
    );
    assert!(output.contains("same session"), "{output}");
    let record = std::fs::read_to_string(record).unwrap();
    assert!(
        record.contains("a finding") && record.contains("reviewBy"),
        "{record}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_command_advertised_before_session_new_returns_is_available_on_the_first_line() {
    let mut steps = opening();
    let opened = steps.pop().unwrap();
    steps.extend([
        update(
            "available_commands_update",
            json!({"availableCommands": [{"name":"summarize","description":"Sums it up"}]}),
        ),
        opened,
        prompt("/summarize"),
        chunk("command received"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (result, drawn) = chat(steps, vec![line("/summarize"), Event::InputClosed], vec![]);
    result.unwrap();
    assert!(drawn.contains("command received"), "{drawn}");
}

#[test]
fn choosing_agents_without_a_turn_keeps_the_last_confirmed_writer() {
    let mut first = opening();
    first.extend([
        prompt("continue"),
        chunk("still here"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut middle = opening_as("Middle", serde_json::Value::Null);
    middle.push(Step::UntilInputCloses);
    let mut last = opening_as("Last", serde_json::Value::Null);
    last.extend([
        prompt("try"),
        Step::Send(json!({"jsonrpc":"2.0","id":3,
        "error":{"code":-32603,"message":"declined"}})),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("middle", "Middle", middle), ("last", "Last", last)],
        others: &Vec::new,
        recorded: true,
    };
    let (result, drawn, _, record) = chat_among(
        first,
        among,
        vec![
            line("/middle"),
            line("/last try"),
            line("continue"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    result.unwrap();
    assert!(
        drawn.contains("(back to Fake: Last's first turn failed)"),
        "{drawn}"
    );
    assert!(drawn.contains("still here"), "{drawn}");
    let events = lines_of_record(&record);
    let rejected = events
        .iter()
        .find(|row| row["stage"] == "rejected")
        .unwrap();
    assert_eq!(rejected["working"], "fake");
}

#[test]
fn a_review_finishing_during_handoff_approval_goes_with_the_following_prompt() {
    use telmoni::chat::reviews::Worker;
    let dir = scratch();
    let release = dir.join("review-may-finish");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&release)
            .status()
            .unwrap()
            .success()
    );
    let mut writer = opening();
    writer.extend([
        prompt("begin"),
        chunk("opening done"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("writer"), &writer);
    let mut review = opening();
    review.extend([
        prompt("inspect"),
        shell("read -r ok < review-may-finish"),
        chunk("late finding"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("reviewer"), &review);
    let mut other = opening();
    other.extend([
        expect_all(&[r#""text":"review that""#, "opening done"]),
        shell(r#"case "$line" in *"late finding"*) exit 11;; esac"#),
        chunk("other ready"),
        done(3, "end_turn"),
        expect_all(&[r#""text":"what changed?""#, "late finding"]),
        shell(r#"case "$line" in *"other ready"*) exit 12;; esac"#),
        chunk("other caught up"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("other"), &other);
    let (tx, rx) = channel();
    let start = |id: &str, slot| {
        let tx = tx.clone();
        Agent::start(&dir.join(id), &[], &dir, None, move |msg| {
            let _ = tx.send(Event::Agent(slot, msg));
        })
    };
    let writer = start("writer", 0).unwrap();
    let launch = |_: &str, number, question| {
        let cwd = dir.clone();
        Ok(Worker::start(
            number,
            question,
            tx.clone(),
            move |_, sink| {
                Ok((
                    Agent::start(&cwd.join("reviewer"), &[], &cwd, None, sink)?,
                    cwd,
                ))
            },
        ))
    };
    let mut output = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [
            ("opening done", vec![line("/ask reviewer inspect")]),
            ("  | late finding", vec![line("yes")]),
            ("other ready", vec![line("what changed?")]),
            ("other caught up", vec![Event::InputClosed]),
        ]
        .into(),
    };
    let mut hints = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [(
            "review #1 · reviewer · model unreported · working",
            vec![line("/other review that")],
        )]
        .into(),
    };
    let mut last = None;
    let mut review_approved = false;
    let mut approve = |question: Option<telmoni::chat::Question>| {
        if question != last
            && let Some((time, "yes or no? ")) = question
        {
            if review_approved {
                std::fs::write(&release, b"go\n").unwrap();
            } else {
                tx.send(Event::Edited("yes".into(), Some(time))).unwrap();
                review_approved = true;
            }
        }
        last = question;
    };
    tx.send(line("begin")).unwrap();
    run(
        writer,
        &rx,
        &mut output,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut approve),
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
            memories: None,
            record: None,
            files: None,
        },
    )
    .unwrap();
    assert!(
        String::from_utf8(output.text)
            .unwrap()
            .contains("other caught up")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

// An agent that stops while its hand-over waits for a yes takes the question with it.
#[test]
fn a_recipient_that_stops_before_the_yes_takes_its_question_with_it() {
    let mut first = opening();
    first.extend([
        prompt("plan it"),
        chunk("a plan"),
        done(3, "end_turn"),
        prompt("yes"),
        chunk("still here"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    // It opens its session and stops.
    let gone = opening_as("Other", serde_json::Value::Null);
    let among = Among {
        seconds: vec![("other-acp", "Other", gone)],
        others: &Vec::new,
        recorded: true,
    };
    let (held, drawn, _, record) = chat_among(
        first,
        among,
        vec![line("plan it"), line("/other review it")],
        vec![(
            "(Other stopped; naming it again starts it anew)",
            vec![line("yes"), Event::InputClosed],
        )],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(
        drawn.ends_with(
            "(Other stopped; naming it again starts it anew)\n\
             (nothing was sent; still Fake)\nstill here\n"
        ),
        "{drawn}"
    );
    assert!(!record.contains(r#""approved""#), "{record}");
    assert!(!record.contains(r#""to":"other-acp""#), "{record}");
}

// The agent before, stopping once another is chosen, leaves the chat with the one chosen.
#[test]
fn the_agent_before_stopping_leaves_the_chat_with_the_one_chosen() {
    // It answers once and stops.
    let mut first = opening();
    first.extend([prompt("plan it"), chunk("a plan"), done(3, "end_turn")]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            "The developer, to Fake: plan it",
            r#""text":"carry on""#,
        ]),
        chunk("carrying"),
        done(3, "end_turn"),
        prompt("and then"),
        chunk("onward"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![line("plan it"), line("/other")],
        vec![(
            "(Fake stopped; naming it again starts it anew)",
            vec![
                line("carry on"),
                line("yes"),
                line("and then"),
                Event::InputClosed,
            ],
        )],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(!drawn.contains("could not be saved"), "{drawn}");
    assert!(
        counted(&drawn).ends_with(
            "? Send it to Other? yes sends it with your message; no sends nothing\n\
             (Other was sent N characters to catch it up)\ncarrying\nonward\n"
        ),
        "{drawn}"
    );
}

// An agent that stops while its model is changed is gone: naming it again starts it anew.
#[test]
fn an_agent_that_stops_while_its_model_is_changed_is_started_anew_when_named() {
    let mut first = opening();
    first.extend([
        prompt("still here"),
        chunk("yes"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let theirs = [("delta", "Delta"), ("gamma", "Gamma")];
    let mut second = opening_as("Other", offering("delta", &theirs));
    second.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"gamma""#,
        ]),
        Step::Exit(3),
    ]);
    let others = || {
        vec![other_offering(
            "other-acp",
            "Other",
            SignIn::SignedIn,
            &theirs,
        )]
    };
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &others,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![
            line("/gamma hi"),
            line("still here"),
            line("/other again"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(
        drawn.starts_with(
            "Fake 1.0\n(starting Other)\n(Other stopped; naming it again starts it anew)\n\
             (nothing was sent; still Fake)\nyes\n(starting Other)\n\
             Before your message, Other would be sent this to catch it up:\n"
        ),
        "{drawn}"
    );
}

// A message an agent cannot take is the agent's stopping, not the chat's output going unread.
#[test]
fn a_message_an_agent_cannot_take_is_an_error_of_the_agents() {
    let mut steps = opening();
    let opened = steps.pop().unwrap();
    // It reads no more, and only then says its session is open.
    steps.extend([shell("exec 0<&-"), opened]);
    let (held, drawn) = chat(steps, vec![line("go")], vec![]);
    let why = held.unwrap_err();
    assert_eq!(why.to_string(), "the agent stopped");
    assert!(why.downcast_ref::<std::io::Error>().is_none(), "{why:?}");
    assert_eq!(drawn, "Fake 1.0\n");
}

// An agent gone before the chat asks it anything stopped before it began, as
// one that goes before it answers.
#[test]
fn an_agent_gone_before_it_is_asked_anything_stopped_before_it_began() {
    let dir = scratch();
    let script = dir.join("agent");
    plant_agent(&script, &[Step::Exit(3)]);
    let (sender, events) = channel();
    let (gone, went) = channel();
    let mut agent = Agent::start(&script, &[], &dir, None, move |message: Incoming| {
        let closed = matches!(message, Incoming::Closed);
        let _ = sender.send(Event::Agent(0, message));
        if closed {
            let _ = gone.send(());
        }
    })
    .unwrap();
    // It has exited, and said so, before the chat writes to it. A child
    // another test is starting can hold its input open an instant longer.
    went.recv().unwrap();
    while agent.notify(acp::cancel("s1")).is_ok() {
        std::thread::yield_now();
    }
    let mut drawn = Vec::new();
    let held = run(
        agent,
        &events,
        &mut drawn,
        None,
        Place {
            cwd: &dir,
            first: "fake",
            agents: Vec::new(),
            others: &Vec::new,
            start: &|_, _| anyhow::bail!("no such agent here"),
            review: &|_, _, _| anyhow::bail!("no reviewer configured"),
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: None,
            record: None,
            files: None,
        },
    );
    assert_eq!(
        held.unwrap_err().to_string(),
        "the agent stopped before it began"
    );
    assert_eq!(drawn, b"");
}

// An agent in the chat is one agent to a line naming it, whatever it calls itself.
#[test]
fn an_agent_in_the_chat_is_named_again_whatever_it_calls_itself() {
    let mut first = opening();
    first.extend([
        prompt("plan it"),
        chunk("a plan"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect(r#""text":"review it""#),
        chunk("fine"),
        done(3, "end_turn"),
        prompt("again"),
        chunk("twice"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other-acp", "The Other One", second)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![
            line("plan it"),
            line("/other review it"),
            line("yes"),
            line("/other again"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(!drawn.contains("could be"), "{drawn}");
    assert!(drawn.ends_with("fine\ntwice\n"), "{drawn}");
}

// A review that is not the last thing an agent missed is still told with its outcome.
#[test]
fn an_earlier_review_is_told_with_its_outcome() {
    use telmoni::chat::reviews::Worker;
    let dir = scratch();
    let mut writer = opening();
    writer.extend([
        expect_all(&[
            r#""text":"what now""#,
            r"review #1 answered, beginning: Review question: check the retry\nfinished\nthe retry never stops\n",
            r"review #2 answered, in full:\nReview question: check the lock\nfinished\nthe lock leaks\n",
        ]),
        chunk("on it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("writer"), &writer);
    for (name, question, finding) in [
        ("one", "check the retry", "the retry never stops"),
        ("two", "check the lock", "the lock leaks"),
    ] {
        let mut review = opening();
        review.extend([
            prompt(question),
            chunk(finding),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        plant_agent(&dir.join(name), &review);
    }
    let (tx, rx) = channel();
    let writer = Agent::start(&dir.join("writer"), &[], &dir, None, {
        let tx = tx.clone();
        move |msg| {
            let _ = tx.send(Event::Agent(0, msg));
        }
    })
    .unwrap();
    let launch = |_: &str, number, question| {
        let cwd = dir.clone();
        let command = cwd.join(if number == 1 { "one" } else { "two" });
        Ok(Worker::start(
            number,
            question,
            tx.clone(),
            move |_, sink| Ok((Agent::start(&command, &[], &cwd, None, sink)?, cwd)),
        ))
    };
    let mut output = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [
            (
                "  | the retry never stops",
                vec![line("/ask reviewer check the lock")],
            ),
            (
                "  | the lock leaks",
                vec![line("what now"), Event::InputClosed],
            ),
        ]
        .into(),
    };
    let mut hints: Vec<u8> = Vec::new();
    let mut last = None;
    let mut approve = |question: Option<telmoni::chat::Question>| {
        if question != last
            && let Some((time, "yes or no? ")) = question
        {
            tx.send(Event::Edited("yes".into(), Some(time))).unwrap();
        }
        last = question;
    };
    tx.send(line("/ask reviewer check the retry")).unwrap();
    run(
        writer,
        &rx,
        &mut output,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut approve),
            names: None,
            board: None,
            settle: Duration::ZERO,
            colour: false,
        }),
        Place {
            cwd: &dir,
            first: "writer",
            agents: vec![("reviewer".into(), "Reviewer".into())],
            others: &Vec::new,
            start: &|_, _| anyhow::bail!("unexpected handoff"),
            review: &launch,
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: None,
            record: None,
            files: None,
        },
    )
    .unwrap();
    let output = String::from_utf8(output.text).unwrap();
    assert!(output.ends_with("on it\n"), "{output}");
    std::fs::remove_dir_all(dir).unwrap();
}

// A review that cannot start says the whole of why, not its last step alone.
#[test]
fn a_review_that_fails_says_the_whole_of_why() {
    use telmoni::chat::reviews::{Update, Worker};
    let (tx, rx) = channel();
    let _worker = Worker::start(1, "anything".into(), tx, |_, _| {
        Err(anyhow::anyhow!("Permission denied").context("copying a.txt for review"))
    });
    match rx.recv().unwrap() {
        Event::Review(1, Update::End(state)) => {
            assert_eq!(
                state,
                "failed (copying a.txt for review: Permission denied)"
            );
        }
        other => panic!("{other:?}"),
    }
}

// Lines typed during a turn go in order: one behind a line that needs a yes waits for it.
#[test]
fn a_line_typed_behind_one_that_needs_a_yes_waits_for_the_answer() {
    let dir = scratch();
    let mut writer = opening();
    writer.extend([
        prompt("go"),
        chunk("working"),
        expect(r#""method":"session/cancel""#),
        done(3, "cancelled"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("writer"), &writer);
    let mut other = opening_as("Other", serde_json::Value::Null);
    other.extend([
        expect(r#""text":"check it""#),
        chunk("checked"),
        done(3, "end_turn"),
        prompt("also this"),
        chunk("and that"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("other"), &other);
    let (tx, rx) = channel();
    let start = |id: &str, slot| {
        let tx = tx.clone();
        Agent::start(&dir.join(id), &[], &dir, None, move |msg| {
            let _ = tx.send(Event::Agent(slot, msg));
        })
    };
    let writer = start("writer", 0).unwrap();
    let typed = |text: &str| Event::Edited(text.to_owned(), None);
    let mut output = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [
            (
                "working",
                vec![typed("/other check it"), typed("also this")],
            ),
            // The chat ends here unless the second line was kept.
            ("checked", vec![Event::InputClosed]),
        ]
        .into(),
    };
    let mut hints = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [(
            "(held until this turn ends)\n(held until this turn ends)\n",
            vec![Event::Interrupt],
        )]
        .into(),
    };
    let mut last = None;
    let mut approve = |question: Option<telmoni::chat::Question>| {
        if question != last
            && let Some((time, "yes or no? ")) = question
        {
            tx.send(Event::Edited("yes".into(), Some(time))).unwrap();
        }
        last = question;
    };
    tx.send(typed("go")).unwrap();
    run(
        writer,
        &rx,
        &mut output,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut approve),
            names: None,
            board: None,
            settle: Duration::ZERO,
            colour: false,
        }),
        Place {
            cwd: &dir,
            first: "writer",
            agents: vec![("other".into(), "Other".into())],
            others: &Vec::new,
            start: &start,
            review: &|_, _, _| anyhow::bail!("no reviewer configured"),
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: None,
            record: None,
            files: None,
        },
    )
    .unwrap();
    let output = String::from_utf8(output.text).unwrap();
    assert!(output.ends_with("checked\nand that\n"), "{output}");
    std::fs::remove_dir_all(dir).unwrap();
}

// A hand-over's question names the agent a no goes back to: the one that last had a turn.
#[test]
fn a_hand_over_question_names_the_agent_a_no_goes_back_to() {
    let mut first = opening();
    first.extend([
        prompt("plan it"),
        chunk("a plan"),
        done(3, "end_turn"),
        prompt("continue"),
        chunk("still here"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut middle = opening_as("Middle", serde_json::Value::Null);
    middle.push(Step::UntilInputCloses);
    let mut last = opening_as("Last", serde_json::Value::Null);
    last.push(Step::UntilInputCloses);
    let among = Among {
        seconds: vec![("middle", "Middle", middle), ("last", "Last", last)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![
            line("plan it"),
            line("/middle"),
            line("/last try"),
            line("no"),
            line("continue"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(
        drawn.ends_with(
            "? Send it to Last? yes sends it with your message; no sends nothing, and Fake stays\n\
             (nothing was sent; still Fake)\nstill here\n"
        ),
        "{drawn}"
    );
}

// A terminal is told the names a line can start with: the chat's commands,
// each agent and each model with how it stands, a name two models share
// given behind its agent's, what is not ready dimmed, and the working
// agent's own commands under the chat's. Each reaches what `/model` reaches
// by it, and one that is not ready leaves the chat where it was.
#[test]
fn the_names_told_reach_what_the_model_list_reaches_by_them() {
    let held = |by: &str| {
        let mine = [("alpha", "Alpha"), ("shared", "Shared")];
        let mut first = opening_offering(offering("alpha", &mine));
        let opened = first.pop().unwrap();
        first.extend([
            update(
                "available_commands_update",
                json!({ "availableCommands": [
                    { "name": "summarize", "description": "Sum it\nup" },
                    { "name": "help", "description": "Its own help" },
                ] }),
            ),
            opened,
            expect_all(&[
                r#""method":"session/set_config_option""#,
                r#""value":"shared""#,
            ]),
            Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
                "result": { "configOptions": offering("shared", &mine) } })),
            Step::UntilInputCloses,
        ]);
        let theirs = [
            ("delta", "Delta"),
            ("shared", "Shared"),
            ("gamma", "Gamma 2"),
        ];
        let mut second = opening_as("Other", offering("delta", &theirs));
        second.extend([
            expect_all(&[
                r#""method":"session/set_config_option""#,
                r#""value":"gamma""#,
            ]),
            Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
                "result": { "configOptions": offering("gamma", &theirs) } })),
            Step::UntilInputCloses,
        ]);
        let others = || {
            vec![
                other_offering("other-acp", "Other", SignIn::SignedIn, &theirs),
                other_offering(
                    "locked",
                    "Locked",
                    SignIn::SignedOut,
                    &[("vault", "Vault 9"), ("cloak", "Clo\u{1b}[2Jak")],
                ),
            ]
        };
        let among = Among {
            seconds: vec![
                ("other-acp", "Other", second),
                ("locked", "Locked", vec![Step::Exit(1)]),
            ],
            others: &others,
            recorded: false,
        };
        let mut told: Vec<Vec<Name>> = Vec::new();
        let mut tell = |names: Vec<Name>| told.push(names);
        let (held, drawn, hints, _) = chat_telling(
            first,
            among,
            vec![
                line("/model"),
                line(&format!("{by}fake/shared")),
                line(&format!("{by}gamma-2")),
                line(&format!("{by}vault-9")),
                Event::InputClosed,
            ],
            vec![],
            Some(vec![]),
            (Duration::ZERO, false),
            Some(&mut tell),
        );
        held.unwrap();
        (drawn, hints, told)
    };
    let (drawn, hints, told) = held("/");
    assert_eq!(
        drawn,
        "Fake 1.0\n(model: Shared)\n\
         (now Other · Gamma 2; what it missed goes with your next message)\n"
    );
    assert!(
        hints.ends_with(
            "(starting Other)\n(Sign in to Locked to use these, with the agent's own program; \
             nothing was sent)\n"
        ),
        "{hints}"
    );
    assert_eq!((drawn, hints), {
        let (drawn, hints, _) = held("/model ");
        (drawn, hints)
    });
    // A row as a list would give it, one that is dimmed marked.
    let rows = |names: &[Name]| -> Vec<String> {
        let row = |name: &Name| {
            format!(
                "{}{}: {}",
                ["", "~"][usize::from(name.dim)],
                name.name,
                name.about
            )
        };
        names.iter().skip(COMMANDS.len()).map(row).collect()
    };
    let asked = |names: &&Vec<Name>| names.iter().any(|name| name.name == "vault-9");
    let once_asked = told.iter().find(asked).unwrap();
    let commands: Vec<&str> = once_asked.iter().map(|name| name.name.as_str()).collect();
    assert_eq!(commands[..COMMANDS.len()], COMMANDS);
    assert_eq!(
        rows(once_asked),
        [
            "fake: Fake · Alpha · working now",
            "other: Other · ready",
            "~locked: Locked · signed out",
            "alpha: Fake · Alpha · working now",
            "fake/shared: Fake · Shared",
            "delta: Other · Delta · ready",
            "other/shared: Other · Shared · ready",
            "gamma-2: Other · Gamma 2 · ready",
            "~vault-9: Locked · Vault 9 · signed out",
            "~cloak: Locked · Clo[2Jak · signed out",
            "summarize: Fake · Sum it up",
        ]
    );
    // The names follow the chat: the other agent works now, with no command of its own.
    assert_eq!(
        rows(told.last().unwrap()),
        [
            "fake: Fake · Shared · in this chat",
            "other: Other · Gamma 2 · working now",
            "~locked: Locked · signed out",
            "alpha: Fake · Alpha",
            "fake/shared: Fake · Shared · in this chat",
            "delta: Other · Delta",
            "other/shared: Other · Shared",
            "gamma-2: Other · Gamma 2 · working now",
            "~vault-9: Locked · Vault 9 · signed out",
            "~cloak: Locked · Clo[2Jak · signed out",
        ]
    );
    // A name that could not be drawn as it is gives way to the model's id.
    let drawn_whole = |name: &Name| !(name.name.clone() + &name.about).contains(char::is_control);
    assert!(told.iter().flatten().all(drawn_whole));
}

/// The chat's own commands, as a list of names begins.
const COMMANDS: [&str; 24] = [
    "model", "mode", "ask", "check", "run", "eval", "runs", "board", "stop", "diff", "keep",
    "discard", "brief", "handoff", "retry", "remember", "memory", "changes", "undo", "redo",
    "usage", "help", "quit", "exit",
];

// Each command a terminal is told is the chat's own, taken as one: told
// before the first agent has started, and with that agent's name after. The
// two that end the chat come last.
#[test]
fn the_commands_told_are_ones_the_chat_takes() {
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let among = Among {
        seconds: Vec::new(),
        others: &Vec::new,
        recorded: false,
    };
    let mut told: Vec<Vec<Name>> = Vec::new();
    let mut tell = |names: Vec<Name>| told.push(names);
    let mut typed: Vec<Event> = COMMANDS
        .iter()
        .map(|command| line(&format!("/{command}")))
        .collect();
    typed.push(Event::InputClosed);
    let (held, drawn, hints, _) = chat_telling(
        steps,
        among,
        typed,
        vec![],
        Some(vec![]),
        (Duration::ZERO, false),
        Some(&mut tell),
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\n");
    assert!(!hints.contains("no agent or model"), "{hints}");
    let names =
        |told: &Vec<Name>| -> Vec<String> { told.iter().map(|name| name.name.clone()).collect() };
    assert_eq!(names(&told[0]), COMMANDS);
    assert_eq!(names(&told[1]), [&COMMANDS[..], &["fake"]].concat());
    assert!(told[1..].iter().all(|names| names == &told[1]));
}

// What an agent says while it answers is drawn without the names being told
// again, and what it then says of its commands is told.
#[test]
fn the_names_are_told_again_for_what_may_change_them_not_for_what_is_drawn() {
    let mut steps = opening();
    steps.push(prompt("hello"));
    steps.extend((0..30).map(|_| chunk("w")));
    steps.extend([
        update(
            "available_commands_update",
            json!({ "availableCommands": [
                { "name": "summarize", "description": "Sum it up" },
            ] }),
        ),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: Vec::new(),
        others: &Vec::new,
        recorded: false,
    };
    let mut told: Vec<Vec<Name>> = Vec::new();
    let mut tell = |names: Vec<Name>| told.push(names);
    let (held, drawn, _, _) = chat_telling(
        steps,
        among,
        vec![line("hello"), Event::InputClosed],
        vec![],
        Some(vec![]),
        (Duration::ZERO, false),
        Some(&mut tell),
    );
    held.unwrap();
    assert_eq!(drawn, format!("Fake 1.0\n{}\n", "w".repeat(30)));
    assert!(told.len() < 30, "told {} times", told.len());
    let last = told.last().unwrap().last().unwrap();
    assert_eq!(
        (last.name.as_str(), last.about.as_str()),
        ("summarize", "Fake · Sum it up")
    );
}

/// A session's options: a model, and its modes with `current` chosen, in
/// two groups.
fn with_modes(current: &str) -> serde_json::Value {
    let mut options = offering("alpha", &[("alpha", "Alpha")]);
    options.as_array_mut().unwrap().push(json!(
        { "id": "mode", "name": "Mode", "category": "mode", "type": "select",
          "currentValue": current, "options": [
            { "group": "careful", "name": "Careful", "options": [
                { "value": "ask", "name": "Ask First", "description": "Asks before\nit writes" },
            ] },
            { "group": "free", "name": "Free", "options": [
                { "value": "auto", "name": "Auto" },
                { "value": "plan", "name": "Plan Only",
                  "description": "Writes\u{1b}[2J nothing" },
            ] },
        ] }
    ));
    options
}

// `/mode` shows the working agent's modes, the chosen one marked, each with
// what the agent says of it; a number or a name picks one, asked through the
// session option that holds them, and the chat says the mode the agent
// answers with, or the one asked for when it agrees and says no more.
#[test]
fn the_mode_list_is_shown_and_a_mode_picked() {
    let mut steps = opening();
    steps.pop();
    steps.extend([
        // Said both ways at once, as adapters do: the option is the one used.
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "s1",
            "configOptions": with_modes("ask"),
            "modes": { "currentModeId": "old",
                "availableModes": [{ "id": "old", "name": "Old" }] } } }),
        ),
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""sessionId":"s1""#,
            r#""configId":"mode""#,
            r#""value":"auto""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": with_modes("auto") } })),
        prompt("go"),
        chunk("in auto"),
        done(4, "end_turn"),
        expect_all(&[r#""configId":"mode""#, r#""value":"plan""#]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 5, "result": { "configOptions": [] } })),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/mode"),
            line("/mode 2"),
            line("go"),
            line(" /mode  plan-only "),
            line("/mode"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         Fake\n* 1) Ask First  (ask): Asks before it writes\n  2) Auto  (auto)\n\
         \x20 3) Plan Only  (plan): Writes[2J nothing\n\
         /mode <number> changes the mode.\n\
         (mode: Auto)\nin auto\n(mode: Plan Only)\n\
         Fake\n  1) Ask First  (ask): Asks before it writes\n  2) Auto  (auto)\n\
         * 3) Plan Only  (plan): Writes[2J nothing\n\
         /mode <number> changes the mode.\n"
    );
}

// Modes an agent gives as the session's own, in no option, are changed as
// the session's mode; and a mode the agent moves to by itself is said, once
// however often it says so.
#[test]
fn a_mode_that_is_the_sessions_own_is_changed_as_its_mode() {
    let moved = |mode: &str| update("current_mode_update", json!({ "currentModeId": mode }));
    let mut steps = opening();
    steps.pop();
    steps.extend([
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "s1",
            "modes": { "currentModeId": "ask", "availableModes": [
                { "id": "ask", "name": "Ask First" },
                { "id": "plan", "name": "Plan", "description": "Writes nothing" },
            ] } } }),
        ),
        expect_all(&[
            r#""method":"session/set_mode""#,
            r#""sessionId":"s1""#,
            r#""modeId":"plan""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3, "result": {} })),
        prompt("go"),
        moved("ask"),
        moved("ask"),
        chunk("asking again"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/mode PLAN"),
            line("go"),
            line("/mode"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(mode: Plan)\n(mode: Ask First)\nasking again\n\
         Fake\n* 1) Ask First  (ask)\n  2) Plan  (plan): Writes nothing\n\
         /mode <number> changes the mode.\n"
    );
}

// A mode an agent moves to while another agent works is kept and not said:
// the mode said is the working agent's.
#[test]
fn a_mode_an_idle_agent_moves_to_is_kept_and_not_said() {
    let mut first = vec![shell("/usr/bin/mkfifo moved told")];
    first.extend(opening());
    first.pop();
    first.extend([
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "s1",
            "modes": { "currentModeId": "ask", "availableModes": [
                { "id": "ask", "name": "Ask First" },
                { "id": "plan", "name": "Plan" },
            ] } } }),
        ),
        prompt("one"),
        chunk("first"),
        done(3, "end_turn"),
        // Read once the other agent has its prompt, and so is the one working.
        shell("/bin/cat moved >/dev/null"),
        update("current_mode_update", json!({ "currentModeId": "plan" })),
        // The chat answers this only after it has taken the mode.
        permission("p", "Edit"),
        answered("p", "cancelled", None),
        shell("echo go >told"),
        expect_all(&[r#""method":"session/prompt""#, r#""text":"back""#]),
        chunk("third"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect_all(&[r#""method":"session/prompt""#, r#""text":"two""#]),
        shell("echo go >moved"),
        shell("/bin/cat told >/dev/null"),
        chunk("second"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other", "Other", second)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![
            line("one"),
            line("/other = two"),
            line("yes"),
            line("/fake back"),
            line("/mode"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    let drawn = counted(&drawn);
    assert!(!drawn.contains("(mode:"), "{drawn}");
    assert!(
        drawn.ends_with(
            "(now Other; sent N characters to catch it up)\nsecond\n\
             (now Fake; sent N characters to catch it up)\nthird\n\
             Fake\n  1) Ask First  (ask)\n* 2) Plan  (plan)\n\
             /mode <number> changes the mode.\n"
        ),
        "{drawn}"
    );
}

// A pick that names no mode, or more than one, or the mode already chosen,
// changes nothing and says so; a mode's id picks it though another mode is
// called the same. A change the agent refuses is said, as is one
// it answers by keeping its mode; a mode it says in its own word and again
// in its answer is said once; and an agent with no modes says it has none.
#[test]
fn a_pick_that_names_no_one_mode_changes_nothing() {
    let modes = |current: &str| {
        json!([{ "id": "m", "name": "Mode", "category": "mode", "type": "select",
            "currentValue": current, "options": [
                { "value": "ask", "name": "Ask First" },
                { "value": "p1", "name": "Plan" },
                { "value": "p2", "name": "plan" },
                { "value": "x", "name": "P1" },
            ] }])
    };
    let mut steps = opening_offering(modes("ask"));
    steps.extend([
        expect_all(&[r#""configId":"m""#, r#""value":"p1""#]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32602, "message": "not\u{1b}[31m now" } })),
        expect(r#""value":"p1""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 4,
            "result": { "configOptions": modes("ask") } })),
        expect(r#""value":"p2""#),
        update("current_mode_update", json!({ "currentModeId": "p2" })),
        update(
            "config_option_update",
            json!({ "configOptions": modes("p2") }),
        ),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 5,
            "result": { "configOptions": modes("p2") } })),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/mode 5"),
            line("/mode 0"),
            line("/mode nothing"),
            line("/mode plan"),
            line("/mode ask"),
            line("/modes"),
            line("/mode p1"),
            line("/mode 2"),
            line("/mode 3"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(no mode `5` here: /mode lists them)\n\
         (no mode `0` here: /mode lists them)\n\
         (no mode `nothing` here: /mode lists them)\n\
         (`plan` could be more than one mode: /mode lists them, to pick by number)\n\
         (already in Ask First)\n\
         (no agent or model is called `modes`: /model lists them; nothing was sent)\n\
         (the agent did not change the mode: not[31m now)\n\
         (the agent kept the mode Ask First)\n(mode: plan)\n"
    );

    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, drawn) = chat(
        steps,
        vec![line("/mode"), line("/mode 1"), Event::InputClosed],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nFake offers no choice of mode.\n(this agent offers no choice of mode)\n"
    );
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

// `/quit` ends a chat with nothing going, and so does `/exit`: at once where
// a person waits at the prompt, the input still open, and in its turn among
// lines already typed, where the ones behind it are dropped and said to be.
#[test]
fn quit_ends_a_quiet_chat_under_either_name() {
    for name in ["/quit", " /exit "] {
        let mut steps = opening();
        steps.extend(telling_if_sent(3));
        let (held, drawn, hints) = chat_at_a_terminal(
            steps,
            vec![],
            vec![("Fake 1.0\n", vec![line(name), read_on()])],
            Some(vec![]),
        );
        held.unwrap();
        assert_eq!(
            (drawn.as_str(), hints.as_str()),
            ("Fake 1.0\n", "> "),
            "{name}"
        );

        let mut steps = opening();
        steps.extend(telling_if_sent(3));
        let (held, drawn, hints) = chat_at_a_terminal(
            steps,
            vec![line(name), line("never sent")],
            vec![],
            Some(vec![("was not sent", vec![read_on()])]),
        );
        held.unwrap();
        assert_eq!(drawn, "Fake 1.0\n", "{name}");
        assert_eq!(hints, "(1 held message was not sent)\n", "{name}");
    }
}

// Where nobody is at a terminal, `/quit` is taken in its turn: the lines
// before it are sent first, a turn in hand ends first, and the lines after
// it are never sent.
#[test]
fn quit_from_a_script_is_taken_in_its_turn() {
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        chunk("first"),
        // The turn stays open until the interrupt that follows the lines.
        expect(r#""method":"session/cancel""#),
        done(3, "cancelled"),
        prompt("two"),
        chunk("second"),
        done(4, "end_turn"),
    ]);
    steps.extend(telling_if_sent(5));
    let (held, drawn) = chat(
        steps,
        vec![line("one")],
        vec![
            (
                "first",
                vec![
                    line("two"),
                    line("/quit"),
                    line("three"),
                    line("four"),
                    Event::Interrupt,
                ],
            ),
            ("were not sent", vec![read_on()]),
        ],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nfirst\n(stopping this turn; interrupt again to end the chat)\n(stopped)\n\
         second\n(2 held messages were not sent)\n"
    );
}

// A person who quits while a turn is in hand is asked once whether to wait
// for it or stop it. On `wait` the turn goes on, what it asks is still
// theirs to answer, nothing new is sent, and the chat ends with the turn.
#[test]
fn quit_during_a_turn_asks_and_can_wait_for_it() {
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        chunk("working"),
        permission("p1", "run it"),
        answered("p1", "selected", Some("allow")),
        chunk(" on"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 7, "inputTokens": 5, "outputTokens": 2 }),
        ),
    ]);
    steps.extend(telling_if_sent(4));
    let (held, drawn, hints) = chat_at_a_terminal(
        steps,
        vec![line("one")],
        vec![],
        Some(vec![
            ("? run it", vec![line("/quit")]),
            ("Still going", vec![line("maybe"), line("wait")]),
            (
                "the chat ends after",
                vec![
                    line("x"),
                    line("1"),
                    line("/ask reviewer anything"),
                    line("more"),
                ],
            ),
            ("7 tokens", vec![read_on()]),
        ]),
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\nworking\n on\n");
    assert_eq!(
        hints,
        "? run it\n  1) Allow   2) Always allow   3) Reject\n\
         ? Still going: this turn. wait ends the chat when that has finished; \
         stop stops it first\n\
         (answer wait or stop)\n(the chat ends after this turn)\n\
         (answer with one of the numbers)\n\
         (the chat is ending: nothing was sent)\n\
         (the chat is ending: nothing was sent)\n\
         (7 tokens: 5 in, 2 out · 7 this chat)\n"
    );
}

// On `stop` the turn is stopped as an interrupt stops it, and the chat ends
// once the agent has said so; a line held behind the turn is dropped, and
// said to be.
#[test]
fn quit_during_a_turn_can_stop_it() {
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        chunk("working"),
        expect_all(&[r#""method":"session/cancel""#, r#""sessionId":"s1""#]),
        ended_using(
            3,
            "cancelled",
            json!({ "totalTokens": 7, "inputTokens": 5, "outputTokens": 2 }),
        ),
    ]);
    steps.extend(telling_if_sent(4));
    let (held, drawn, hints) = chat_at_a_terminal(
        steps,
        vec![line("one")],
        vec![("working", vec![line("held back"), line("/exit")])],
        Some(vec![
            ("Still going", vec![line(" Stop ")]),
            ("7 tokens", vec![read_on()]),
        ]),
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\nworking\n(stopped)\n");
    assert_eq!(
        hints,
        "(held until this turn ends)\n(1 held message was not sent)\n\
         ? Still going: this turn. wait ends the chat when that has finished; \
         stop stops it first\n\
         (stopping this turn; the chat ends after)\n\
         (7 tokens: 5 in, 2 out · 7 this chat)\n"
    );
}

// Nobody is asked once the input has closed: a `/quit` taken then ends the
// chat after the turn in hand, as the input's end does.
#[test]
fn quit_after_the_input_closed_asks_nothing() {
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        chunk("working"),
        permission("p1", "run it"),
        answered("p1", "cancelled", None),
        chunk(" on"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 7, "inputTokens": 5, "outputTokens": 2 }),
        ),
    ]);
    steps.extend(telling_if_sent(4));
    let (held, drawn, hints) = chat_at_a_terminal(
        steps,
        vec![line("one")],
        vec![("working", vec![Event::InputClosed, line("/quit")])],
        Some(vec![("7 tokens", vec![read_on()])]),
    );
    held.unwrap();
    assert!(drawn.ends_with(" on\n"), "{drawn}");
    assert!(!hints.contains("Still going"), "{hints}");
}

// A line typed before the quit question could be read does not answer it.
#[test]
fn a_line_typed_before_the_quit_question_could_be_read_does_not_answer_it() {
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        chunk("working"),
        expect(r#""method":"session/cancel""#),
        done(3, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let (held, _, hints) = chat_at_a_terminal_settling(
        steps,
        vec![line("one")],
        vec![("working", vec![line("/quit")])],
        Some(vec![
            ("Still going", vec![line("stop")]),
            (
                "typed before the question could be read",
                vec![Event::Interrupt],
            ),
        ]),
        Duration::from_secs(3600),
    );
    held.unwrap();
    assert!(!hints.contains("the chat ends after"), "{hints}");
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

// A person who quits while a review is at work is asked the same question.
// On `stop`, here its first letter, the review is stopped as `/stop` stops
// it, its end is drawn, and the chat ends then.
#[test]
fn quit_with_a_review_at_work_can_stop_it() {
    let mut reviewer = reviewing("check it");
    reviewer.extend([chunk("looking"), Step::UntilInputCloses]);
    let (held, drawn, hints) = chat_with_a_reviewer(
        reviewer,
        vec![line("/ask reviewer check it")],
        [
            vec![("review #1 · stopped]", vec![read_on()])],
            vec![(
                "· Small · working)",
                vec![Event::Edited("/quit".into(), None)],
            )],
        ],
        &mut |asked| yes_then(asked, "s"),
        None,
    );
    held.unwrap();
    assert!(
        drawn.contains("[reviewer · Small · review #1 · stopped]\n"),
        "{drawn}"
    );
    assert!(
        hints.ends_with(
            "(review #1 · reviewer · Small · working)\n\
             ? Still going: review #1. wait ends the chat when that has finished; \
             stop stops it first\n\
             (stopping review #1; the chat ends after)\n"
        ),
        "{hints}"
    );
}

// On `wait` the review goes on to its end, its answer is drawn, and the chat
// ends then. Meanwhile nothing new is sent, though the turn has ended and the
// writer is free: not the line held behind that turn, nor one typed after.
#[test]
fn quit_can_wait_for_a_review_and_sends_nothing_meanwhile() {
    let mut writer = opening();
    writer.extend([
        prompt("one"),
        chunk("working"),
        expect(r#""method":"session/cancel""#),
        done(3, "cancelled"),
    ]);
    let mut reviewer = reviewing("check it");
    reviewer.extend([
        chunk("a finding"),
        shell("read -r go < release"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints) = chat_with_a_writer_and_a_reviewer(
        Some(writer),
        reviewer,
        vec![line("one")],
        [
            vec![
                ("working", vec![line("/ask reviewer check it")]),
                ("(stopped)", vec![Event::Edited("after".into(), None)]),
                ("review #1 · finished]", vec![read_on()]),
            ],
            vec![
                (
                    "· Small · working)",
                    vec![line("later"), Event::Edited("/quit".into(), None)],
                ),
                ("the chat ends after", vec![Event::Interrupt]),
            ],
        ],
        &mut |asked| yes_then(asked, "wait"),
        Some("(the chat is ending: nothing was sent)"),
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nworking\n(stopping this turn; interrupt again to end the chat)\n(stopped)\n\
         [reviewer · Small · review #1 · finished]\n  | a finding\n"
    );
    assert!(
        hints.ends_with(
            "(held until this turn ends)\n(1 held message was not sent)\n\
             ? Still going: this turn and review #1. wait ends the chat when that has \
             finished; stop stops it first\n\
             (the chat ends after this turn and review #1)\n\
             (the chat is ending: nothing was sent)\n"
        ),
        "{hints}"
    );
}

// A message that waits for a change of model is dropped by `/quit` as a held
// one is: the agent's answer to the change, coming after, sends nothing.
#[test]
fn quit_sends_no_message_that_waited_for_a_change_of_model() {
    let models = [("alpha", "Alpha"), ("beta", "Beta")];
    let mut writer = opening_offering(offering("alpha", &models));
    writer.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"beta""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("beta", &models) } })),
    ]);
    let mut reviewer = reviewing("check it");
    reviewer.extend([chunk("looking"), Step::UntilInputCloses]);
    let (held, drawn, hints) = chat_with_a_writer_and_a_reviewer(
        Some(writer),
        reviewer,
        vec![line("/ask reviewer check it")],
        [
            vec![
                ("(model: Beta)", vec![line("/stop 1")]),
                ("review #1 · stopped]", vec![read_on()]),
            ],
            vec![(
                "· Small · working)",
                vec![line("/beta hello"), Event::Edited("/quit".into(), None)],
            )],
        ],
        &mut |asked| yes_then(asked, "wait"),
        None,
    );
    held.unwrap();
    assert!(!drawn.contains("SENT"), "{drawn}");
    assert!(
        hints.ends_with(
            "(1 held message was not sent)\n\
             ? Still going: review #1. wait ends the chat when that has finished; \
             stop stops it first\n\
             (the chat ends after review #1)\n(stopping review 1)\n"
        ),
        "{hints}"
    );
}

// A question left unanswered when the chat is told to end is dropped with
// it: a review shown for a yes is not started by a yes that comes after.
#[test]
fn quit_drops_a_review_shown_for_a_yes() {
    let mut reviewer = reviewing("check it");
    reviewer.extend([chunk("looking"), Step::UntilInputCloses]);
    let mut asked_before = 0;
    let (held, drawn, hints) = chat_with_a_reviewer(
        reviewer,
        vec![line("/ask reviewer check it")],
        [
            vec![("review #1 · stopped]", vec![read_on()])],
            vec![
                ("· Small · working)", vec![line("/ask reviewer once more")]),
                ("the chat ends after", vec![line("/stop 1")]),
            ],
        ],
        &mut |asked| {
            asked_before += 1;
            match (asked, asked_before) {
                ("yes or no? ", 2) => "/quit",
                // Its first letter answers as the word does.
                ("wait or stop? ", _) => "w",
                _ => "yes",
            }
        },
        None,
    );
    held.unwrap();
    assert!(drawn.contains("review #1 · stopped]"), "{drawn}");
    assert!(!hints.contains("review #2"), "{hints}");
    assert!(
        hints.ends_with("(the chat ends after review #1)\n(stopping review 1)\n"),
        "{hints}"
    );
}

// A chat that goes on after `/quit`, a review still at work, has dropped the
// message that was shown for a yes: no answer that comes after sends it.
#[test]
fn a_message_shown_for_a_yes_is_not_sent_by_a_yes_after_quit() {
    let mut writer = opening();
    writer.extend([prompt("one"), chunk("done one"), done(3, "end_turn")]);
    let mut reviewer = reviewing("check it");
    reviewer.extend([chunk("looking"), Step::UntilInputCloses]);
    let mut asked_before = 0;
    let (held, drawn, hints) = chat_with_a_writer_and_a_reviewer(
        Some(writer),
        reviewer,
        vec![line("one")],
        [
            vec![
                ("done one", vec![line("/ask reviewer check it")]),
                ("review #1 · stopped]", vec![read_on()]),
            ],
            vec![
                ("· Small · working)", vec![line("/other two")]),
                ("the chat ends after", vec![line("/stop 1")]),
            ],
        ],
        &mut |asked| {
            asked_before += 1;
            match (asked, asked_before) {
                ("yes or no? ", 2) => "/quit",
                ("wait or stop? ", _) => "wait",
                _ => "yes",
            }
        },
        None,
    );
    held.unwrap();
    assert!(!drawn.contains("SENT"), "{drawn}");
    assert!(
        hints.ends_with(
            "(the message shown for a yes was not sent)\n\
             ? Still going: review #1. wait ends the chat when that has finished; \
             stop stops it first\n\
             (the chat ends after review #1)\n(stopping review 1)\n"
        ),
        "{hints}"
    );
}

// A message shown for a yes is not sent by a chat told to end, whose `/quit`
// is no answer to the question: the hand-over stays as it was prepared, for
// the chat reopened to retry.
#[test]
fn quit_leaves_a_message_shown_for_a_yes_unsent() {
    let mut first = opening();
    first.extend([
        prompt("one"),
        chunk("a"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend(telling_if_sent(3));
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &Vec::new,
        recorded: true,
    };
    let (held, drawn, hints, record) = chat_among(
        first,
        among,
        vec![line("one"), line("/other two"), line("/quit"), line("yes")],
        vec![],
        Some(vec![("held message was not sent", vec![read_on()])]),
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\na\n");
    assert!(
        hints.ends_with(
            "(the message shown for a yes was not sent)\n(1 held message was not sent)\n"
        ),
        "{hints}"
    );
    let record = lines_of_record(&record);
    let prepared = |line: &serde_json::Value| line["handoff"]["stage"] == "prepared";
    assert!(record.iter().any(prepared), "{record:?}");
    let moved_on =
        |line: &serde_json::Value| line.get("stage").is_some() || line.get("approved").is_some();
    assert!(!record.iter().any(moved_on), "{record:?}");
}

// `/usage` says what each agent said it used in the chat, how full its
// context is, and its plan's limit with when that was said. A turn that
// said nothing is named as not counted; before any has ended, that is said.
#[test]
fn usage_is_what_each_agent_said_and_names_what_none_said() {
    let resets = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 50 * 3600
        + 1800;
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        update(
            "usage_update",
            json!({ "used": 45200, "size": 200_000, "_meta": { "_claude/rateLimit": {
                "status": "allowed", "rateLimitType": "seven_day",
                "unifiedWindows": { "seven_day": { "utilization": 0.11, "resetsAt": resets } },
            } } }),
        ),
        chunk("first"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 17202, "inputTokens": 3501, "outputTokens": 5,
                "cachedReadTokens": 13696, "cachedWriteTokens": 0 }),
        ),
        prompt("two"),
        chunk("second"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/usage"),
            line("one"),
            line("two"),
            line(" /usage "),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(no agent has said anything of its use in this chat yet)\nfirst\nsecond\n\
         Fake: 17.2k tokens in 1 turn: 3.5k in, 5 out, 13.7k cached\n\
         \x20   not counted: 1 turn that said nothing\n\
         \x20   context: 45.2k of 200.0k tokens\n\
         \x20   plan: 11% of the seven day limit, resets in 2d 2h, said just now\n\
         In all: 17.2k tokens, not counting what was not said\n"
    );
}

// A recorded chat counts its agents' use as the chat's. Reopened, it counts
// what they say from then on, and says that it does: what they used before
// is not kept.
#[test]
fn use_in_a_reopened_chat_is_said_to_be_counted_from_there() {
    let fresh = "(no agent has said anything of its use in this chat yet)\n\
         (7 tokens: 5 in, 2 out · 7 this chat)\n\
         Fake: 7 tokens in 1 turn: 5 in, 2 out\n\
         In all: 7 tokens\n";
    let again = "(no agent has said anything of its use since this chat was reopened)\n\
         (7 tokens: 5 in, 2 out · 7 since reopened)\n\
         Fake: 7 tokens in 1 turn: 5 in, 2 out\n\
         In all: 7 tokens\n\
         Counted since this chat was reopened: what was used before is not kept.\n";
    for (reopened, shown) in [(false, fresh), (true, again)] {
        let dir = scratch();
        let record = dir.join("chat.jsonl");
        if reopened {
            std::fs::write(&record, "{\"chat\":1,\"cwd\":\"/\",\"started\":1}\n").unwrap();
        }
        let mut steps = opening();
        steps.extend([
            prompt("one"),
            chunk("a"),
            ended_using(
                3,
                "end_turn",
                json!({ "totalTokens": 7, "inputTokens": 5, "outputTokens": 2 }),
            ),
            Step::UntilInputCloses,
        ]);
        plant_agent(&dir.join("agent"), &steps);
        let (tx, rx) = channel();
        let from_agent = tx.clone();
        let agent = Agent::start(&dir.join("agent"), &[], &dir, None, move |message| {
            let _ = from_agent.send(Event::Agent(0, message));
        })
        .unwrap();
        for typed in ["/usage", "one", "/usage", "/quit"] {
            tx.send(line(typed)).unwrap();
        }
        let (mut drawn, mut hints) = (Vec::new(), Vec::new());
        run(
            agent,
            &rx,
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
                cwd: &dir,
                first: "fake",
                agents: Vec::new(),
                others: &Vec::new,
                start: &|_, _| anyhow::bail!("no other agent here"),
                review: &|_, _, _| anyhow::bail!("no reviewer here"),
                run: &|_| anyhow::bail!("no run here"),
                view: &|_, _, _| anyhow::bail!("no run here"),
                test: &|_| anyhow::bail!("no tests here"),
                runs: None,
                evaluations: None,
                memories: None,
                record: Some(record),
                files: None,
            },
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(String::from_utf8(drawn).unwrap(), "Fake 1.0\na\n");
        assert_eq!(
            String::from_utf8(hints).unwrap(),
            shown,
            "reopened: {reopened}"
        );
    }
}

// Each agent's use is its own: a plan's limit one agent said is not put to
// another's turn, an agent that said nothing of any turn is named as not
// counted, and the chat's total is every agent's.
#[test]
fn usage_is_kept_by_agent() {
    let mut first = opening();
    first.extend([
        prompt("one"),
        update(
            "usage_update",
            json!({ "used": 5, "size": 10, "_meta": { "_claude/rateLimit": {
                "rateLimitType": "five_hour",
                "unifiedWindows": { "five_hour": { "utilization": 0.5 } },
            } } }),
        ),
        chunk("a"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 100, "inputTokens": 60, "outputTokens": 40 }),
        ),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect(r#""text":"two""#),
        chunk("b"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 10, "inputTokens": 6, "outputTokens": 4 }),
        ),
        Step::UntilInputCloses,
    ]);
    let mut third = opening_as("Quiet", serde_json::Value::Null);
    third.extend([
        expect(r#""text":"three""#),
        chunk("c"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other-acp", "Other", second), ("quiet", "Quiet", third)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, hints, _) = chat_among(
        first,
        among,
        vec![
            line("one"),
            line("/other two"),
            line("yes"),
            line("/quiet three"),
            line("yes"),
            line("/usage"),
            Event::InputClosed,
        ],
        vec![],
        Some(vec![]),
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert_eq!(
        counted(&drawn),
        "Fake 1.0\na\n(now Other; sent N characters to catch it up)\nb\n\
         (now Quiet; sent N characters to catch it up)\nc\n"
    );
    for line in [
        "(100 tokens: 60 in, 40 out · 100 this chat · plan: 50% of the five hour limit)\n",
        "(10 tokens: 6 in, 4 out · 110 this chat)\n",
    ] {
        assert!(hints.contains(line), "{hints}");
    }
    assert!(
        hints.ends_with(
            "Fake: 100 tokens in 1 turn: 60 in, 40 out\n\
             \x20   context: 5 of 10 tokens\n\
             \x20   plan: 50% of the five hour limit, said just now\n\
             Other: 10 tokens in 1 turn: 6 in, 4 out\n\
             Quiet: not counted: 1 turn that said nothing\n\
             In all: 110 tokens, not counting what was not said\n"
        ),
        "{hints}"
    );
}

// What a review said it used is counted apart from the writer's turns, by
// its reviewer; one that ends without saying is named as not counted.
#[test]
fn usage_counts_a_review_apart_from_the_writers_turns() {
    let reviewer = |end: Step| {
        let mut steps = reviewing("check it");
        steps.extend([chunk("a finding"), end, Step::UntilInputCloses]);
        steps
    };
    let asking = |end: Step| {
        chat_with_a_reviewer(
            reviewer(end),
            vec![line("/ask reviewer check it")],
            [
                vec![(
                    "review #1 · finished]",
                    vec![line("/usage"), line("/quit"), read_on()],
                )],
                vec![],
            ],
            &mut |asked| yes_then(asked, ""),
            None,
        )
    };
    let used = json!({ "totalTokens": 50, "inputTokens": 30, "outputTokens": 20 });
    let (held, _, hints) = asking(ended_using(3, "end_turn", used));
    held.unwrap();
    assert!(
        hints.ends_with(
            "reviewer, reviewing: 50 tokens in 1 review: 30 in, 20 out\nIn all: 50 tokens\n"
        ),
        "{hints}"
    );
    let (held, _, hints) = asking(done(3, "end_turn"));
    held.unwrap();
    assert!(
        hints.ends_with("reviewer, reviewing: not counted: 1 review that said nothing\n"),
        "{hints}"
    );
    // One that never reached a model has used nothing to count.
    let (held, drawn, hints) = chat_with_a_reviewer(
        vec![Step::Exit(1)],
        vec![line("/ask reviewer check it")],
        [
            vec![(
                "review #1 · failed",
                vec![line("/usage"), line("/quit"), read_on()],
            )],
            vec![],
        ],
        &mut |asked| yes_then(asked, ""),
        None,
    );
    held.unwrap();
    assert!(drawn.contains("review #1 · failed (reviewer"), "{drawn}");
    assert!(
        hints.ends_with("(no agent has said anything of its use in this chat yet)\n"),
        "{hints}"
    );
}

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

// A turn's changes to the files are shown, put back on a yes, and that taken
// back on another: the person's index, branch and commits are never touched,
// and their uncommitted work, staged, unstaged and never seen by Git, is as
// it was once the turn is undone.
#[test]
fn a_turns_changes_are_shown_put_back_and_that_taken_back() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("gone.txt", "going\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    checkout.write("a.txt", "one\ntwo\n");
    checkout.git(&["add", "a.txt"]);
    checkout.write("a.txt", "one\ntwo\nthree\n");
    checkout.write("new.txt", "new\n");
    let before = checkout.state();
    assert!(
        before[0].contains(" MM "),
        "staged and unstaged: {before:?}"
    );

    let mut steps = opening();
    steps.extend([
        prompt("edit"),
        shell("printf 'one\\ntwo\\nTHREE\\nfour\\n' >a.txt"),
        shell("printf 'made\\n' >made.txt"),
        shell("/bin/rm gone.txt"),
        chunk("edited"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let after = std::cell::RefCell::new(None);
    let files = |checkout: &Checkout| {
        ["a.txt", "new.txt", "made.txt", "gone.txt"].map(|path| checkout.read(path))
    };
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "edit"),
            then("> ", || {
                let now = checkout.state();
                // The turn changed the files, and nothing of the person's Git.
                assert_eq!(now[1..], before[1..]);
                *after.borrow_mut() = Some(now);
                vec![line("/changes")]
            }),
            typing("> ", "/changes a.txt"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(checkout.state(), before);
                assert_eq!(
                    files(&checkout),
                    [
                        Some("one\ntwo\nthree\n".to_owned()),
                        Some("new\n".to_owned()),
                        None,
                        Some("going\n".to_owned())
                    ]
                );
                vec![line("/redo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(Some(checkout.state()), *after.borrow());
                assert_eq!(
                    files(&checkout),
                    [
                        Some("one\ntwo\nTHREE\nfour\n".to_owned()),
                        Some("new\n".to_owned()),
                        Some("made\n".to_owned()),
                        None
                    ]
                );
                vec![Event::InputClosed]
            }),
        ],
    );
    held.unwrap();
    let undid = "The developer undid Fake's turn (\"edit\") in the files, putting 3 files back \
                 as before it: a.txt, gone.txt, made.txt";
    let took_back = "The developer took back the undo of Fake's turn (\"edit\"), leaving 3 \
                     files as before that undo: a.txt, gone.txt, made.txt";
    assert_eq!(
        drawn,
        format!("Fake 1.0\nedited\n({undid})\n({took_back})\n")
    );
    assert_eq!(
        hints,
        "> (this turn changed 3 files; /changes shows them and /undo puts them back)\n\
         > Fake's turn (\"edit\") changed 3 files:\n\
         \x20 changed  a.txt  +2 -1\n\
         \x20 deleted  gone.txt  -1\n\
         \x20 added    made.txt  +1\n\
         /changes <file> shows how one changed; /undo puts the turn's files back.\n\
         > In Fake's turn (\"edit\"):\n\
         ± a.txt\n\
         \x20 - three\n\
         \x20 + THREE\n\
         \x20 + four\n\
         > To put back what Fake's turn (\"edit\") changed:\n\
         \x20 a.txt  goes back to how it was\n\
         \x20 gone.txt  comes back\n\
         \x20 made.txt  is deleted\n\
         ? Put these 3 files back? yes does; no leaves every file as it is\n\
         yes or no? (/redo takes that back; each agent is told when it is next sent a message)\n\
         > To take back the undo of Fake's turn (\"edit\"):\n\
         \x20 a.txt  goes back to how it was\n\
         \x20 gone.txt  is deleted\n\
         \x20 made.txt  comes back\n\
         ? Take that back in these 3 files? yes does; no leaves every file as it is\n\
         yes or no? (each agent is told when it is next sent a message)\n\
         > "
    );
    // Each line of the record names the files as they then were: before the
    // turn and after it, and either side of each putting back.
    let rows = lines_of_record(&record);
    assert_eq!(rows.len(), 6, "{record}");
    let (before, after) = (snapshot(&rows[2]), snapshot(&rows[3]));
    assert_ne!(before, after);
    assert_eq!(
        rows[2],
        json!({ "by": "developer", "to": "fake", "text": "edit", "snapshot": before })
    );
    assert_eq!(rows[3]["by"], "fake");
    assert_eq!(
        rows[4],
        json!({ "told": undid, "undo": before, "was": after, "snapshot": before })
    );
    assert_eq!(
        rows[5],
        json!({ "told": took_back, "redo": before, "was": before, "snapshot": after })
    );
}

/// The snapshot a line of a record names.
fn snapshot(row: &serde_json::Value) -> String {
    row["snapshot"].as_str().unwrap().to_owned()
}

// What changes in the files between two turns is said once, shown by /brief,
// and told to the agent with the next message; and a file changed again
// since a turn is marked where that turn's files are offered to be put back,
// a no leaving every file as it is.
#[test]
fn a_change_outside_a_turn_is_said_and_told_to_the_agent() {
    const OUTSIDE: &str = "Files here changed outside any agent's turn, by the developer or a \
                           program of theirs: changed a.txt, changed b.txt, added dev.txt";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("b.txt", "b\n");
    let mut steps = opening();
    steps.extend([
        prompt("first"),
        shell("printf 'one\\nagent\\n' >a.txt"),
        done(3, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!("- {OUTSIDE}\\n"),
            r#""text":"second""#,
        ]),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let kept = |checkout: &Checkout| {
        ["a.txt", "b.txt", "dev.txt"].map(|path| checkout.read(path).unwrap())
    };
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "first"),
            then("> ", || {
                checkout.write("a.txt", "one\nagent\nmine\n");
                checkout.write("b.txt", "B\n");
                checkout.write("dev.txt", "dev\n");
                vec![line("/brief")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "no"),
            then("> ", || {
                assert_eq!(kept(&checkout), ["one\nagent\nmine\n", "B\n", "dev\n"]);
                vec![line("second")]
            }),
            typing("> ", "/changes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let said = format!("Fake 1.0\n({OUTSIDE})\n(no file was put back)\n(Fake was sent ");
    assert!(drawn.starts_with(&said), "{drawn}");
    assert!(
        drawn.ends_with(" characters to catch it up)\n") && drawn.lines().count() == 4,
        "{drawn}"
    );
    assert!(
        hints.starts_with(
            "> (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > Fake would be sent:\n"
        ),
        "{hints}"
    );
    assert_eq!(
        hints.matches(&format!("  | - {OUTSIDE}\n")).count(),
        1,
        "{hints}"
    );
    assert!(
        hints.ends_with(
            "> To put back what Fake's turn (\"first\") changed:\n\
             \x20 a.txt  goes back to how it was  (changed again since: that goes too)\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? > > Fake's turn (\"first\") changed 1 file:\n\
             \x20 changed  a.txt  +1 -0\n\
             Since then:\n\
             \x20 changed  a.txt  +1 -0\n\
             \x20 changed  b.txt  +1 -1\n\
             \x20 added    dev.txt  +1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > "
        ),
        "{hints}"
    );
    // The change is on record once, as the files were when it was seen: the
    // second turn began from there, and changed nothing.
    let rows = lines_of_record(&record);
    let told: Vec<_> = rows
        .iter()
        .filter(|row| row.get("told").is_some())
        .collect();
    assert_eq!(told.len(), 1, "{record}");
    let seen = snapshot(told[0]);
    assert_eq!(*told[0], json!({ "told": OUTSIDE, "snapshot": seen }));
    let turns: Vec<_> = rows.iter().filter(|row| row.get("by").is_some()).collect();
    let second: Vec<_> = turns.iter().skip(2).map(|row| snapshot(row)).collect();
    assert_eq!(second, [seen.clone(), seen]);
}

// Each /undo puts back the turn before the last one put back, and each /redo
// takes the last one back, the agent told of each with its next message; a
// turn that then changes a file ends what can be taken back.
#[test]
fn undo_goes_back_a_turn_at_a_time_and_a_new_change_ends_what_redo_takes_back() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "a1\n");
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'a2\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("two"),
        shell("printf 'b\\n' >b.txt"),
        done(4, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            "putting 1 file back as before it: b.txt\\n- The developer undid",
            "putting 1 file back as before it: a.txt\\n- The developer took back",
            "leaving 1 file as before that undo: a.txt\\n- The developer took back",
            "leaving 1 file as before that undo: b.txt\\n- The developer undid",
            r#""text":"three""#,
        ]),
        shell("printf 'c\\n' >c.txt"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let files = |checkout: &Checkout| ["a.txt", "b.txt", "c.txt"].map(|path| checkout.read(path));
    let held = |a: &str, b: Option<&str>| [Some(a.to_owned()), b.map(str::to_owned), None];
    let (ended, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            typing("> ", "two"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(files(&checkout), held("a2\n", None));
                vec![line("/undo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(files(&checkout), held("a1\n", None));
                vec![line("/undo")]
            }),
            typing("> ", "/redo"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(files(&checkout), held("a2\n", None));
                vec![line("/redo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(files(&checkout), held("a2\n", Some("b\n")));
                vec![line("/redo")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(files(&checkout), held("a2\n", None));
                vec![line("three")]
            }),
            typing("> ", "/redo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    ended.unwrap();
    assert_eq!(
        files(&checkout),
        [Some("a2\n".to_owned()), None, Some("c\n".to_owned())]
    );
    let count = |text: &str, part: &str| text.matches(part).count();
    assert_eq!(
        count(&drawn, "(The developer undid Fake's turn (\"two\")"),
        2
    );
    assert_eq!(
        count(&drawn, "(The developer undid Fake's turn (\"one\")"),
        1
    );
    assert_eq!(
        count(
            &drawn,
            "(The developer took back the undo of Fake's turn (\"one\")"
        ),
        1
    );
    assert_eq!(
        count(
            &drawn,
            "(The developer took back the undo of Fake's turn (\"two\")"
        ),
        1
    );
    assert_eq!(
        count(
            &hints,
            "(no turn in this chat has changed a file to put back)\n"
        ),
        1
    );
    assert_eq!(count(&hints, "(no /undo to take back)\n"), 2);
    assert!(
        hints.ends_with(
            "(this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > (no /undo to take back)\n> "
        ),
        "{hints}"
    );
}

// Files that change after the person was shown what would be put back are
// left as they are: the yes was to what was shown.
#[test]
fn files_that_change_after_they_were_shown_are_not_put_back() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'agent\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            typing("> ", "/undo"),
            then("yes or no? ", || {
                checkout.write("other.txt", "mine\n");
                vec![line("yes")]
            }),
            then("> ", || {
                assert_eq!(checkout.read("a.txt").unwrap(), "agent\n");
                vec![line("/undo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.read("other.txt").unwrap(), "mine\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (Files here changed outside any agent's turn, by the developer or a program of \
         theirs: added other.txt)\n\
         (nothing was put back: the files changed after you were shown what would be)\n\
         (The developer undid Fake's turn (\"go\") in the files, putting 1 file back as before \
         it: a.txt)\n"
    );
    assert_eq!(hints.matches("? Put this file back?").count(), 2, "{hints}");
}

// A chat reopened keeps what can be put back and what can be taken back, and
// says what changed in the files while it was closed; and a turn's changes
// are counted from the files as they are when its message is sent, not as
// they were when what the agent would be sent was shown.
#[test]
fn a_reopened_chat_keeps_what_can_be_put_back_and_says_what_changed_meanwhile() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'agent\\n' >a.txt"),
        chunk("did it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, _, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    checkout.write("dev.txt", "mine\n");

    let mut steps = opening();
    steps.extend([
        expect_all(&[r#""method":"session/prompt""#, r#""text":"next""#]),
        shell("printf 'c\\n' >c.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "/redo"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(checkout.read("a.txt").unwrap(), "agent\n");
                vec![line("next")]
            }),
            // What the agent would be sent is shown for a yes, and the files
            // change while it is.
            then("yes or no? ", || {
                checkout.write("dev2.txt", "mine too\n");
                vec![line("yes")]
            }),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let outside = |file: &str| {
        format!(
            "(Files here changed outside any agent's turn, by the developer or a program of \
             theirs: added {file})\n"
        )
    };
    let shown = format!(
        "Fake 1.0\n\
         (reopened: 3 turns before this; the last 3 follow)\n\
         > go (to Fake)\n\
         [Fake]\n\
         did it\n\
         (The developer undid Fake's turn (\"go\") in the files, putting 1 file back as before \
         it: a.txt)\n\
         (the agent has not seen these: they go with your next message, shown first)\n\
         {}\
         (The developer took back the undo of Fake's turn (\"go\"), leaving 1 file as before \
         that undo: a.txt)\n\
         {}\
         (Fake was sent ",
        outside("dev.txt"),
        outside("dev2.txt")
    );
    assert!(drawn.starts_with(&shown), "{drawn}");
    assert_eq!(drawn.lines().count(), shown.lines().count(), "{drawn}");
    assert!(
        hints.ends_with("(this turn changed 1 file; /changes shows it and /undo puts it back)\n> "),
        "{hints}"
    );
    // The turn began from the files as they were seen when it was sent.
    let rows = lines_of_record(&record);
    let seen = rows.iter().rfind(|row| row.get("told").is_some()).unwrap();
    let sent = rows.iter().rfind(|row| row["by"] == "developer").unwrap();
    assert_eq!(snapshot(sent), snapshot(seen), "{record}");

    // Reopened again, both turns can be put back, the last one first.
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "/undo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let files = ["a.txt", "c.txt", "dev.txt", "dev2.txt"].map(|path| checkout.read(path));
    assert_eq!(
        files,
        [
            Some("one\n".to_owned()),
            None,
            Some("mine\n".to_owned()),
            Some("mine too\n".to_owned())
        ]
    );
    assert!(
        hints.starts_with(
            "(last handoff from fake to fake: the receiving agent answered; the message will \
             not be repeated)\n\
             > To put back what Fake's turn (\"next\") changed:\n\
             \x20 c.txt  is deleted\n\
             ? Put this file back? yes does; no leaves every file as it is\n"
        ),
        "{hints}"
    );
    assert!(
        hints.contains(
            "> To put back what Fake's turn (\"go\") changed:\n\
             \x20 a.txt  goes back to how it was\n"
        ),
        "{hints}"
    );
    assert!(
        hints.ends_with("> (no turn in this chat has changed a file to put back)\n> "),
        "{hints}"
    );
}

// A turn the chat ended in the middle of is said when the chat is reopened,
// with the files that changed since it began: those are shown, each as it
// changed since then, and can be put back.
#[test]
fn a_turn_that_never_finished_is_said_and_can_be_put_back_when_the_chat_is_reopened() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("edit"),
        shell("printf 'half\\n' >a.txt"),
        Step::Exit(1),
    ]);
    let (held, _, _, _) = chat_in(&checkout, steps, vec![typing("> ", "edit")]);
    assert_eq!(held.unwrap_err().to_string(), "the agent stopped");

    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "/changes"),
            typing("> ", "/changes a.txt"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    let unfinished = "Fake's turn (\"edit\") never finished; since it began, by it or outside \
                      it: changed a.txt";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             (reopened: 1 turns before this; the last 1 follow)\n\
             > edit (to Fake)\n\
             (the agent has not seen these: they go with your next message, shown first)\n\
             ({unfinished})\n\
             (The developer undid Fake's turn (\"edit\") in the files, putting 1 file back as \
             before it: a.txt)\n"
        )
    );
    assert_eq!(
        hints,
        "> Fake's turn (\"edit\") never finished; since it began, by it or outside it, 1 file \
         changed:\n\
         \x20 changed  a.txt  +1 -1\n\
         /changes <file> shows how one changed; /undo puts the turn's files back.\n\
         > Since Fake's turn (\"edit\") began, which never finished, by it or outside it:\n\
         ± a.txt\n\
         \x20 - one\n\
         \x20 + half\n\
         > To put back what changed since Fake's turn (\"edit\") began, by it or outside it:\n\
         \x20 a.txt  goes back to how it was\n\
         ? Put this file back? yes does; no leaves every file as it is\n\
         yes or no? (/redo takes that back; each agent is told when it is next sent a message)\n\
         > "
    );
    let rows = lines_of_record(&record);
    let told = rows.iter().find(|row| row.get("unfinished").is_some());
    let told = told.unwrap();
    assert_eq!(
        *told,
        json!({ "told": unfinished, "unfinished": "Fake", "snapshot": snapshot(told) })
    );
}

// A turn that never finished and changed no file is not blamed for what
// changes later: that is told as changed outside a turn, however often the
// chat is reopened.
#[test]
fn a_turn_that_never_finished_and_changed_nothing_is_not_blamed_for_what_changes_later() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([prompt("idle"), Step::Exit(1)]);
    let (held, _, _, _) = chat_in(&checkout, steps, vec![typing("> ", "idle")]);
    held.unwrap_err();

    let reopened = |thens| {
        let mut steps = opening();
        steps.push(Step::UntilInputCloses);
        let (held, drawn, hints, record) = chat_in(&checkout, steps, thens);
        held.unwrap();
        (drawn, hints, record)
    };
    let (drawn, hints, record) = reopened(vec![
        then("> ", || {
            checkout.write("a.txt", "mine\n");
            vec![line("/changes")]
        }),
        then("> ", || vec![Event::InputClosed]),
    ]);
    assert!(!drawn.contains("never finished"), "{drawn}");
    assert!(
        drawn.ends_with(
            "(Files here changed outside any agent's turn, by the developer or a program of \
             theirs: changed a.txt)\n"
        ),
        "{drawn}"
    );
    assert_eq!(
        hints,
        "> (no turn in this chat has changed a file that a snapshot covers)\n> "
    );
    let rows = lines_of_record(&record);
    let closed: Vec<_> = rows
        .iter()
        .filter(|row| row.get("unfinished").is_some())
        .collect();
    assert_eq!(closed.len(), 1, "{record}");
    assert_eq!(
        *closed[0],
        json!({ "unfinished": "Fake", "snapshot": snapshot(closed[0]) })
    );

    let (drawn, hints, _) = reopened(vec![
        typing("> ", "/undo"),
        then("> ", || vec![Event::InputClosed]),
    ]);
    assert!(!drawn.contains("never finished"), "{drawn}");
    assert_eq!(
        hints,
        "> (no turn in this chat has changed a file to put back)\n> "
    );
    assert_eq!(checkout.read("a.txt").unwrap(), "mine\n");
}

// A folder in no Git working tree has no snapshots: the chat goes on, its
// record names none, nothing is kept for it, and each command that needs one
// says why there is none.
#[test]
fn a_folder_in_no_working_tree_says_so_when_a_snapshot_is_asked_for() {
    let checkout = Checkout::plain();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'agent\\n' >a.txt"),
        chunk("did it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            typing("> ", "/changes"),
            typing("> ", "/undo"),
            typing("> ", "/redo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\ndid it\n");
    let none = "(no snapshot of the files here: this folder is not in a Git working tree)\n";
    assert_eq!(hints, format!("> > {none}> {none}> {none}> "));
    let rows = lines_of_record(&record);
    assert_eq!(rows.len(), 4, "{record}");
    assert!(
        rows.iter().all(|row| row.get("snapshot").is_none()),
        "{record}"
    );
    assert!(!checkout.0.join("chats").join("one.files").exists());
    assert_eq!(checkout.read("a.txt").unwrap(), "agent\n");

    // Reopened once the folder is a working tree, it still takes none until
    // one is wanted: its record never saw the files, so nothing is to tell.
    checkout.git(&["init", "--quiet", "--initial-branch=main"]);
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, _, _, _) = chat_in(
        &checkout,
        steps,
        vec![then("> ", || vec![Event::InputClosed])],
    );
    held.unwrap();
    assert!(!checkout.0.join("chats").join("one.files").exists());
}

// A snapshot that cannot be taken is said once and the chat goes on, its
// turns not covered; one is taken again as soon as it can be.
#[test]
fn a_snapshot_that_cannot_be_taken_is_said_once_and_tried_again() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let large = checkout.work().join("large.bin");
    let made = std::fs::File::create(&large).unwrap();
    made.set_len((1 << 28) + 1).unwrap();
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("two"),
        done(4, "end_turn"),
        prompt("three"),
        shell("printf 'three\\n' >a.txt"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            typing("> ", "two"),
            typing("> ", "/undo"),
            then("> ", || {
                std::fs::remove_file(&large).unwrap();
                vec![line("three")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (no snapshot of the files here could be taken: the files here are more than 256 MiB \
         together)\n\
         (The developer undid Fake's turn (\"three\") in the files, putting 1 file back as \
         before it: a.txt)\n"
    );
    assert_eq!(
        hints,
        "> > > (no snapshot of the files here: the files here are more than 256 MiB together)\n\
         > (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
         > To put back what Fake's turn (\"three\") changed:\n\
         \x20 a.txt  goes back to how it was\n\
         ? Put this file back? yes does; no leaves every file as it is\n\
         yes or no? (/redo takes that back; each agent is told when it is next sent a message)\n\
         > "
    );
    let rows = lines_of_record(&record);
    let covered: Vec<bool> = rows
        .iter()
        .filter(|row| row.get("by").is_some())
        .map(|row| row.get("snapshot").is_some())
        .collect();
    assert_eq!(
        covered,
        [false, false, false, false, true, true],
        "{record}"
    );
}

// Files shown for a yes are left as they are when the chat is told to end
// instead, and the list of what is going says what the question is.
#[test]
fn quitting_leaves_the_files_shown_for_a_yes_as_they_are() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'agent\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            typing("> ", "/undo"),
            typing("yes or no? ", "/runs"),
            typing("yes or no? ", "/quit"),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "agent\n");
    assert_eq!(drawn, "Fake 1.0\n");
    assert!(
        hints.ends_with(
            "yes or no? Writer · Fake · files to put back need approval  \n\
             yes or no? (no file was put back)\n"
        ),
        "{hints}"
    );
    assert!(!record.contains("told"), "{record}");
}

// What an agent says it changed where no snapshot covers is named, since it
// is neither shown nor put back: a file outside the folder, one Git ignores
// and one kept out as it may hold a secret. One it named and never wrote is
// not, nor is one a snapshot shows: one it made, and one its turn left
// ignored, which is listed as still there.
#[test]
fn what_an_agent_says_it_changed_where_no_snapshot_covers_is_named() {
    let checkout = Checkout::new();
    checkout.write(".gitignore", "*.log\n");
    checkout.write("a.txt", "one\n");
    checkout.write("gen.txt", "one\n");
    let work = checkout.work();
    let said = |id: &str, path: &str| {
        update(
            "tool_call",
            json!({ "toolCallId": id, "kind": "edit", "title": format!("Edit {id}"),
            "status": "completed", "content": [{ "type": "diff", "path": path,
                "oldText": "", "newText": "x\n" }] }),
        )
    };
    let log = work.join("build.log");
    let mut steps = opening();
    steps.extend([
        prompt("edit"),
        shell("printf 'x\\n' >a.txt"),
        shell("printf 'x\\n' >build.log"),
        shell("printf 'KEY=synthetic\\n' >.env"),
        shell("printf 'x\\n' >made.txt"),
        shell("printf 'x\\n' >gen.txt"),
        shell("printf 'gen.txt\\n' >>.gitignore"),
        said("t1", &work.join("a.txt").to_string_lossy()),
        said("t2", &log.to_string_lossy()),
        said("t3", "/elsewhere/x.txt"),
        said("t4", "never.txt"),
        said("t5", ".env"),
        said("t6", "made.txt"),
        said("t7", "gen.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "edit"),
            typing("> ", "/changes"),
            typing("> ", "/undo"),
            typing("yes or no? ", "no"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let also = format!(
        "Fake also said it changed these, which no snapshot covers, so they are neither shown \
         nor put back: {}, /elsewhere/x.txt, .env\n",
        log.display()
    );
    assert_eq!(
        hints,
        format!(
            "> (this turn changed 4 files; /changes shows them and /undo puts them back)\n\
             > Fake's turn (\"edit\") changed 4 files:\n\
             \x20 changed  .gitignore  +1 -0\n\
             \x20 changed  a.txt  +1 -1\n\
             \x20 unknown  gen.txt  (still there: no snapshot covers it now)\n\
             \x20 added    made.txt  +1\n\
             {also}\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > To put back what Fake's turn (\"edit\") changed:\n\
             \x20 .gitignore  goes back to how it was\n\
             \x20 a.txt  goes back to how it was\n\
             \x20 gen.txt  stays as it is: no snapshot holds what is there now\n\
             \x20 made.txt  is deleted\n\
             {also}\
             ? Put these 3 files back? yes does; no leaves every file as it is\n\
             yes or no? > "
        )
    );
}

// How one file changed is shown line by line where it is text of a length to
// show, and said otherwise; a name that is no file here, one that did not
// change, one no snapshot covers, and a folder are each said to be so.
#[test]
fn how_a_file_changed_is_shown_or_why_it_is_not() {
    let checkout = Checkout::new();
    std::fs::write(checkout.work().join("bin.dat"), b"\x00\x01").unwrap();
    checkout.write("run.sh", "#!/bin/sh\n");
    checkout.write("long.txt", &"line\n".repeat(300_000));
    checkout.write("same.txt", "same\n");
    checkout.write(".env", "KEY=one\n");
    checkout.write("sub/in.txt", "in\n");
    let mut steps = opening();
    steps.extend([
        prompt("odd"),
        shell("printf 'KEY=two\\n' >.env"),
        shell("printf '\\000\\002\\003' >bin.dat"),
        shell("/bin/chmod 755 run.sh"),
        shell("printf 'more\\n' >>long.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let whole = checkout.work().join("run.sh");
    let whole: &'static str = Box::leak(format!("/changes {}", whole.display()).into_boxed_str());
    let (held, _, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "odd"),
            typing("> ", "/changes"),
            typing("> ", "/changes bin.dat"),
            typing("> ", "/changes ./run.sh"),
            typing("> ", whole),
            typing("> ", "/changes long.txt"),
            typing("> ", "/changes same.txt"),
            typing("> ", "/changes ../a.txt"),
            typing("> ", "/changes .env"),
            typing("> ", "/changes nosuch.txt"),
            typing("> ", "/changes sub"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read(".env").unwrap(), "KEY=two\n");
    let run = "> In Fake's turn (\"odd\"):\n± run.sh\n  (its permissions changed)\n";
    assert_eq!(
        hints,
        format!(
            "> (this turn changed 3 files; /changes shows them and /undo puts them back)\n\
             > Fake's turn (\"odd\") changed 3 files:\n\
             \x20 changed  bin.dat  (not text)\n\
             \x20 changed  long.txt  +1 -0\n\
             \x20 changed  run.sh  (its permissions)\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > In Fake's turn (\"odd\"):\n± bin.dat\n  (it is not text)\n\
             {run}{run}\
             > In Fake's turn (\"odd\"):\n± long.txt\n  (it is too long to show here)\n\
             > (`same.txt` did not change in Fake's turn (\"odd\") or since)\n\
             > (`../a.txt` is no file in this folder)\n\
             > (no snapshot covers `.env`: nothing shows whether it changed)\n\
             > (`nosuch.txt` is no file here, and no snapshot holds one)\n\
             > (`sub` is a folder: name a file in it)\n\
             > "
        )
    );
}

// A folder that becomes a Git working tree while its chat is open is
// snapshotted from then on: a turn before that is not covered, and one after
// can be put back.
#[test]
fn a_folder_that_becomes_a_working_tree_is_snapshotted_from_then_on() {
    let checkout = Checkout::plain();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("first"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("second"),
        shell("printf 'three\\n' >a.txt"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "first"),
            typing("> ", "/undo"),
            then("> ", || {
                checkout.git(&["init", "--quiet", "--initial-branch=main"]);
                vec![line("second")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (The developer undid Fake's turn (\"second\") in the files, putting 1 file back as \
         before it: a.txt)\n"
    );
    assert!(
        hints.starts_with(
            "> > (no snapshot of the files here: this folder is not in a Git working tree)\n\
             > (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > To put back what Fake's turn (\"second\") changed:\n"
        ),
        "{hints}"
    );
}

// A file no snapshot covers any longer, one ignored since say, is not said to
// be deleted while it is still there: it is told apart wherever the files are
// listed, and stays as it is when its turn's files are put back.
#[test]
fn a_file_no_snapshot_covers_now_is_not_said_to_be_deleted_and_stays_as_it_is() {
    const OUTSIDE: &str = "Files here changed outside any agent's turn, by the developer or a \
                           program of theirs: added .gitignore, no longer snapshotted out/a.txt";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("make"),
        shell("printf 'two\\n' >a.txt; mkdir out; printf 'made\\n' >out/a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "make"),
            then("> ", || {
                checkout.write(".gitignore", "out/\n");
                vec![line("/changes")]
            }),
            typing("> ", "/changes out/a.txt"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.read("out/a.txt").unwrap(), "made\n");
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             ({OUTSIDE})\n\
             (The developer undid Fake's turn (\"make\") in the files, putting 1 file back as \
             before it: a.txt)\n"
        )
    );
    assert_eq!(
        hints,
        "> (this turn changed 2 files; /changes shows them and /undo puts them back)\n\
         > Fake's turn (\"make\") changed 2 files:\n\
         \x20 changed  a.txt  +1 -1\n\
         \x20 added    out/a.txt  +1\n\
         Since then:\n\
         \x20 added    .gitignore  +1\n\
         \x20 unknown  out/a.txt  (still there: no snapshot covers it now)\n\
         /changes <file> shows how one changed; /undo puts the turn's files back.\n\
         > In Fake's turn (\"make\"):\n\
         ± out/a.txt\n\
         \x20 + made\n\
         Since then:\n\
         ± out/a.txt\n\
         \x20 (it is still there: no snapshot covers it now)\n\
         > To put back what Fake's turn (\"make\") changed:\n\
         \x20 a.txt  goes back to how it was\n\
         \x20 out/a.txt  stays as it is: no snapshot holds what is there now\n\
         ? Put this file back? yes does; no leaves every file as it is\n\
         yes or no? (/redo takes that back; each agent is told when it is next sent a message)\n\
         > "
    );
}

// A turn whose only file no snapshot covers now has nothing to put back: the
// file is named, no question is asked, and it stays.
#[test]
fn a_turn_whose_files_no_snapshot_covers_now_has_nothing_to_put_back() {
    let checkout = Checkout::new();
    let mut steps = opening();
    steps.extend([
        prompt("make"),
        shell("mkdir out; printf 'made\\n' >out/a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "make"),
            then("> ", || {
                checkout.write(".git/info/exclude", "out/\n");
                vec![line("/undo")]
            }),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("out/a.txt").unwrap(), "made\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (Files here changed outside any agent's turn, by the developer or a program of \
         theirs: no longer snapshotted out/a.txt)\n"
    );
    assert_eq!(
        hints,
        "> (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
         > To put back what Fake's turn (\"make\") changed:\n\
         \x20 out/a.txt  stays as it is: no snapshot holds what is there now\n\
         (no file would change: nothing to put back)\n\
         > "
    );
}

// A list of many files is cut short and says how many more there are: in
// what is told of them, where a turn's changes are shown and where they are
// offered to be put back, which still puts every one of them back.
#[test]
fn a_list_of_many_files_is_cut_short_and_every_file_is_still_put_back() {
    let checkout = Checkout::new();
    checkout.write("keep.txt", "kept\n");
    let mut steps = opening();
    steps.extend([
        prompt("many"),
        shell("i=100; while [ $i -lt 301 ]; do printf 'x\\n' >f$i; i=$((i+1)); done"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "many"),
            then("> ", || {
                for n in 100..121 {
                    checkout.write(&format!("f{n}"), "mine\n");
                }
                vec![line("/changes")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let mut there: Vec<String> = std::fs::read_dir(checkout.work())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    there.sort();
    assert_eq!(there, [".git", "keep.txt"]);
    let twenty = |how: &str| {
        let names: Vec<String> = (100..120).map(|n| format!("{how}f{n}")).collect();
        names.join(", ")
    };
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             (Files here changed outside any agent's turn, by the developer or a program of \
             theirs: {}, and 1 more)\n\
             (The developer undid Fake's turn (\"many\") in the files, putting 201 files back as \
             before it: {}, and 181 more)\n",
            twenty("changed "),
            twenty("")
        )
    );
    assert!(
        hints.starts_with(
            "> (this turn changed 201 files; /changes shows them and /undo puts them back)\n\
             > Fake's turn (\"many\") changed 201 files:\n\
             \x20 added    f100  +1\n"
        ),
        "{hints}"
    );
    assert_eq!(hints.matches("\n  added    f").count(), 200, "{hints}");
    assert!(
        hints.contains(
            "\n  added    f299  +1\n\
             \x20 and 1 more\n\
             Since then:\n\
             \x20 changed  f100  +1 -1\n"
        ),
        "{hints}"
    );
    assert_eq!(hints.matches("\n  changed  f").count(), 21, "{hints}");
    assert_eq!(hints.matches("  is deleted").count(), 200, "{hints}");
    let again = "  is deleted  (changed again since: that goes too)\n";
    assert_eq!(hints.matches(again).count(), 21, "{hints}");
    assert!(
        hints.contains(
            "\n  f299  is deleted\n\
             \x20 and 1 more\n\
             ? Put these 201 files back? yes does; no leaves every file as it is\n"
        ),
        "{hints}"
    );
}

// What cannot be put back is left and named: a file a folder now stands in
// place of is said to stay before the question is asked, and one that cannot
// be written is named after it, the others put back.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_put_back_is_left_and_named() {
    use std::os::unix::fs::PermissionsExt;
    let checkout = Checkout::new();
    for path in ["a.txt", "b.txt", "ro/c.txt"] {
        checkout.write(path, "one\n");
    }
    let mut steps = opening();
    steps.extend([
        prompt("edit"),
        shell("for f in a.txt b.txt ro/c.txt; do printf 'two\\n' >$f; done"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let locked = checkout.work().join("ro");
    let lock = |mode: u32| {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    // Whoever may write anywhere, as root may, is not stopped by a folder's mode.
    let stopped = std::cell::Cell::new(true);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "edit"),
            then("> ", || {
                std::fs::remove_file(checkout.work().join("b.txt")).unwrap();
                checkout.write("b.txt/mine.txt", "mine\n");
                lock(0o555);
                if std::fs::write(locked.join("probe"), "").is_ok() {
                    std::fs::remove_file(locked.join("probe")).unwrap();
                    stopped.set(false);
                }
                vec![line("/undo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || {
                lock(0o755);
                vec![Event::InputClosed]
            }),
        ],
    );
    lock(0o755);
    held.unwrap();
    assert_eq!(
        hints,
        "> (this turn changed 3 files; /changes shows them and /undo puts them back)\n\
         > To put back what Fake's turn (\"edit\") changed:\n\
         \x20 a.txt  goes back to how it was\n\
         \x20 b.txt  stays as it is: a folder is there now\n\
         \x20 ro/c.txt  goes back to how it was\n\
         ? Put these 2 files back? yes does; no leaves every file as it is\n\
         yes or no? (/redo takes that back; each agent is told when it is next sent a message)\n\
         > "
    );
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.read("b.txt/mine.txt").unwrap(), "mine\n");
    if !stopped.get() {
        return;
    }
    assert_eq!(checkout.read("ro/c.txt").unwrap(), "two\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (Files here changed outside any agent's turn, by the developer or a program of theirs: \
         deleted b.txt, added b.txt/mine.txt)\n\
         (The developer undid Fake's turn (\"edit\") in the files, putting 1 file back as before \
         it: a.txt; not put back: ro/c.txt (Permission denied (os error 13)))\n"
    );
}

// Files that change while a question stands are not the turn's: they are
// said to have changed outside it, and the turn's own changes are counted
// from the files as they are when the answer is given. A turn asked for at
// length is named by the start of what was asked.
#[test]
fn files_that_change_while_a_question_stands_are_not_the_turns() {
    const ASKED: &str = "second, which goes on for long enough that the turn is named by its start";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([prompt("first"), done(3, "end_turn"), Step::UntilInputCloses]);
    let (held, ..) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "first"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();

    let mut steps = opening();
    steps.extend([
        prompt(ASKED),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", ASKED),
            then("yes or no? ", || {
                checkout.write("dev.txt", "dev\n");
                vec![line("yes")]
            }),
            typing("> ", "/changes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert!(
        drawn.contains(
            "\n(Files here changed outside any agent's turn, by the developer or a program of \
             theirs: added dev.txt)\n"
        ),
        "{drawn}"
    );
    let start: String = ASKED.chars().take(60).collect();
    assert!(ASKED.len() > 60 && !start.ends_with(' '), "{start}");
    assert!(
        hints.ends_with(&format!(
            "? Send it to Fake? yes sends it with your message; no sends nothing\n\
             yes or no? (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > Fake's turn (\"{start}…\") changed 1 file:\n\
             \x20 changed  a.txt  +1 -1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > "
        )),
        "{hints}"
    );
}

// What happened to the files is told to every agent with what it missed: one
// that joins later is told of an undo made before it came, its own turn's
// files are put back under its name, and the first agent is told of both
// when the chat goes back to it.
#[test]
fn an_undo_is_told_to_an_agent_that_joins_later_and_to_the_one_gone_back_to() {
    const FIRST: &str = "- The developer undid Fake's turn (\\\"first\\\") in the files, putting 1 \
                         file back as before it: a.txt\\n";
    const SECOND: &str = "- The developer undid Other's turn (\\\"hello\\\") in the files, putting \
                          1 file back as before it: b.txt\\n";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("first"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            FIRST,
            SECOND,
            r#""text":"again""#,
        ]),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut other = opening_as("Other", serde_json::Value::Null);
    other.extend([
        expect_all(&[r#""method":"session/prompt""#, FIRST, r#""text":"hello""#]),
        shell("printf 'bee\\n' >b.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in_among(
        &checkout,
        steps,
        vec![("other", "Other", other)],
        vec![
            typing("> ", "first"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "/other hello"),
            typing("yes or no? ", "yes"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "/fake again"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.read("b.txt"), None);
    for told in [
        "\n(The developer undid Fake's turn (\"first\") in the files, putting 1 file back as \
         before it: a.txt)\n",
        "\n(The developer undid Other's turn (\"hello\") in the files, putting 1 file back as \
         before it: b.txt)\n",
    ] {
        assert_eq!(drawn.matches(told).count(), 1, "{drawn}");
    }
    assert!(
        hints.contains(
            "> To put back what Other's turn (\"hello\") changed:\n\
             \x20 b.txt  is deleted\n\
             ? Put this file back? yes does; no leaves every file as it is\n"
        ),
        "{hints}"
    );
}

// What changes while no snapshot can be taken is told once one can be, in a
// line that blames no turn: a turn not seen at both its ends is not one to
// put back, and the next is counted from the files as they are then. Why
// none was taken is said once each time that begins, where it begins, and
// not again after a command has said it; a chat reopened says the same.
#[test]
fn what_changes_while_no_snapshot_can_be_taken_is_told_and_no_turn_is_blamed() {
    const UNSEEN: &str = "Files here changed in an agent's turn or outside one, with no snapshot \
                          of them taken then to say which: ";
    const LARGE: &str = "the files here are more than 256 MiB together";
    let checkout = Checkout::new();
    for name in ["a", "b", "c", "d", "e", "f", "g"] {
        checkout.write(&format!("{name}.txt"), "one\n");
    }
    let large = checkout.work().join("large.bin");
    let grow = || {
        let made = std::fs::File::create(&large).unwrap();
        made.set_len((1 << 28) + 1).unwrap();
    };
    let told = |files: &str| format!("- {UNSEEN}{files}\\n");
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'agent\\n' >a.txt"),
        done(3, "end_turn"),
        // No snapshot at either end.
        prompt("two"),
        shell("printf 'agent\\n' >c.txt"),
        done(4, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            &told("changed b.txt, changed c.txt, changed d.txt"),
            r#""text":"three""#,
        ]),
        shell("printf 'agent\\n' >e.txt"),
        done(5, "end_turn"),
        // None at its end: the agent makes more than one covers.
        prompt("four"),
        shell("printf 'agent\\n' >f.txt"),
        shell("/bin/dd if=/dev/null of=large.bin bs=1 seek=268435457 2>/dev/null"),
        chunk("did four"),
        done(6, "end_turn"),
        // None at its start: the agent deletes that.
        expect_all(&[
            r#""method":"session/prompt""#,
            &told("changed f.txt"),
            r#""text":"five""#,
        ]),
        shell("/bin/rm large.bin"),
        shell("printf 'agent\\n' >g.txt"),
        chunk("did five"),
        done(7, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            then("> ", || {
                grow();
                checkout.write("b.txt", "mine\n");
                vec![line("/changes")]
            }),
            typing("> ", "two"),
            then("> ", || {
                std::fs::remove_file(&large).unwrap();
                checkout.write("d.txt", "mine\n");
                vec![line("three")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "four"),
            then("> ", || {
                std::fs::remove_file(&large).unwrap();
                vec![line("/changes")]
            }),
            then("files back.\n> ", || {
                grow();
                vec![line("five")]
            }),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let missed = format!("(no snapshot of the files here could be taken: {LARGE})\n");
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             ({UNSEEN}changed b.txt, changed c.txt, changed d.txt)\n\
             (Fake was sent N characters to catch it up)\n\
             (The developer undid Fake's turn (\"three\") in the files, putting 1 file back as \
             before it: e.txt)\n\
             (Fake was sent N characters to catch it up)\n\
             did four\n\
             {missed}\
             ({UNSEEN}changed f.txt)\n\
             {missed}\
             (Fake was sent N characters to catch it up)\n\
             did five\n"
        )
    );
    assert_eq!(
        hints,
        format!(
            "> (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > (no snapshot of the files here: {LARGE})\n\
             > > (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > To put back what Fake's turn (\"three\") changed:\n\
             \x20 e.txt  goes back to how it was\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? (/redo takes that back; each agent is told when it is next sent a \
             message)\n\
             > > Fake's turn (\"one\") changed 1 file:\n\
             \x20 changed  a.txt  +1 -1\n\
             Since then:\n\
             \x20 changed  b.txt  +1 -1\n\
             \x20 changed  c.txt  +1 -1\n\
             \x20 changed  d.txt  +1 -1\n\
             \x20 changed  f.txt  +1 -1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > > "
        )
    );
    let files = ["a", "b", "c", "d", "e", "f", "g"]
        .map(|name| checkout.read(&format!("{name}.txt")).unwrap());
    let kept = ["agent", "mine", "agent", "mine", "one", "agent", "agent"];
    assert_eq!(files, kept.map(|held| format!("{held}\n")));
    // Only the first and third turns were seen at both their ends, and the
    // third began from the files as they were when what had changed was told.
    let rows = lines_of_record(&record);
    let covered: Vec<bool> = rows
        .iter()
        .filter(|row| row.get("by").is_some())
        .map(|row| row.get("snapshot").is_some())
        .collect();
    assert_eq!(
        covered,
        [
            true, true, false, false, true, true, true, false, false, true
        ],
        "{record}"
    );
    let unseen: Vec<_> = rows
        .iter()
        .filter(|row| {
            row["told"]
                .as_str()
                .is_some_and(|told| told.starts_with(UNSEEN))
        })
        .collect();
    assert_eq!(unseen.len(), 2, "{record}");
    let sent: Vec<_> = rows.iter().filter(|row| row["by"] == "developer").collect();
    assert_eq!(snapshot(sent[2]), snapshot(unseen[0]), "{record}");

    // Reopened, the chat tells what the last turn left untold, and still has
    // the two turns it saw whole: the first to put back, the third's undo to
    // take back.
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "/undo"),
            typing("yes or no? ", "no"),
            typing("> ", "/redo"),
            typing("yes or no? ", "no"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert!(
        drawn.ends_with(&format!(
            "({UNSEEN}changed g.txt)\n(no file was put back)\n(no file was put back)\n"
        )),
        "{drawn}"
    );
    assert_eq!(drawn.matches("changed g.txt").count(), 1, "{drawn}");
    assert!(
        hints.ends_with(
            "> To put back what Fake's turn (\"one\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? > To take back the undo of Fake's turn (\"three\"):\n\
             \x20 e.txt  goes back to how it was\n\
             ? Take that back in this file? yes does; no leaves every file as it is\n\
             yes or no? > "
        ),
        "{hints}"
    );
    let rows = lines_of_record(&record);
    let last = rows.iter().rfind(|row| row.get("told").is_some()).unwrap();
    let seen = snapshot(last);
    assert_eq!(
        *last,
        json!({ "told": format!("{UNSEEN}changed g.txt"), "snapshot": seen })
    );
}

// An undo that leaves the files more than a snapshot covers cannot be taken
// back, and says so: its turn is no longer one to put back, and what the
// files are then is told, by the chat reopened too, once a snapshot can be
// taken again.
#[test]
fn an_undo_with_no_snapshot_after_it_cannot_be_taken_back() {
    const LARGE: &str = "the files here are more than 256 MiB together";
    let checkout = Checkout::new();
    // With this file, exactly what a snapshot covers.
    checkout.write("a.txt", "aaaaaaaaaaaaaaaaaaa\n");
    let big = std::fs::File::create(checkout.work().join("big.bin")).unwrap();
    big.set_len((1 << 28) - 20).unwrap();
    let mut steps = opening();
    steps.extend([
        prompt("shrink"),
        shell("printf 'a\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "shrink"),
            // Ten bytes more: with the file as it was, more than is covered.
            then("> ", || {
                checkout.write("b.txt", "123456789\n");
                vec![line("/undo")]
            }),
            typing("yes or no? ", "yes"),
            typing("> ", "/redo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "aaaaaaaaaaaaaaaaaaa\n");
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             (Files here changed outside any agent's turn, by the developer or a program of \
             theirs: added b.txt)\n\
             (The developer undid Fake's turn (\"shrink\") in the files, putting 1 file back as \
             before it: a.txt)\n\
             (no snapshot of the files here could be taken: {LARGE})\n"
        )
    );
    assert_eq!(
        hints,
        format!(
            "> (taking a first snapshot of the files here)\n\
             (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > To put back what Fake's turn (\"shrink\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? (no snapshot could be taken after: this cannot be taken back)\n\
             > (no snapshot of the files here: {LARGE})\n\
             > "
        )
    );
    let rows = lines_of_record(&record);
    let undo = rows.iter().find(|row| row.get("undo").is_some()).unwrap();
    assert!(
        undo.get("snapshot").is_none() && undo["was"].is_string(),
        "{record}"
    );

    std::fs::remove_file(checkout.work().join("b.txt")).unwrap();
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "/redo"),
            typing("> ", "/undo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert!(
        drawn.ends_with(
            "(Files here changed in an agent's turn or outside one, with no snapshot of them \
             taken then to say which: changed a.txt, deleted b.txt)\n"
        ),
        "{drawn}"
    );
    assert!(
        hints.ends_with(
            "> (no /undo to take back)\n\
             > (no turn in this chat has changed a file to put back)\n\
             > "
        ),
        "{hints}"
    );
}

// A folder that is no working tree any longer, its chat having seen the
// files, has that said when a message is next sent: the turn is not covered,
// and the snapshots taken before are kept.
#[test]
fn a_folder_that_is_no_working_tree_any_longer_is_said_when_a_message_is_sent() {
    const NONE: &str = "this folder is not in a Git working tree";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, _, _) = chat_in(
        &checkout,
        steps,
        vec![typing("> ", "go"), then("> ", || vec![Event::InputClosed])],
    );
    held.unwrap();
    std::fs::remove_dir_all(checkout.work().join(".git")).unwrap();

    let mut steps = opening();
    steps.extend([
        expect_all(&[r#""method":"session/prompt""#, r#""text":"next""#]),
        shell("printf 'three\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "next"),
            typing("yes or no? ", "yes"),
            typing("> ", "/undo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
    let said = format!("(no snapshot of the files here could be taken: {NONE})\n");
    assert_eq!(drawn.matches(&said).count(), 1, "{drawn}");
    assert!(
        counted(&drawn).ends_with(&format!(
            "{said}(Fake was sent N characters to catch it up)\n"
        )),
        "{drawn}"
    );
    assert!(
        hints.ends_with(&format!(
            "yes or no? > (no snapshot of the files here: {NONE})\n> "
        )),
        "{hints}"
    );
    let rows = lines_of_record(&record);
    let covered: Vec<bool> = rows
        .iter()
        .filter(|row| row.get("by").is_some())
        .map(|row| row.get("snapshot").is_some())
        .collect();
    assert_eq!(covered, [true, true, false, false], "{record}");
    assert!(checkout.0.join("chats").join("one.files").is_dir());
}

// A turn the agent could not finish, and one the person stopped, have what
// they changed in the files shown and put back like any other.
#[test]
fn a_turn_that_failed_or_was_stopped_has_its_changes_shown_and_put_back() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("b.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'half\\n' >a.txt"),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32603, "message": "over its limit" } })),
        prompt("two"),
        shell("printf 'half\\n' >b.txt"),
        expect(r#""method":"session/cancel""#),
        done(4, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            then("> ", || vec![line("two"), Event::Interrupt]),
            typing("> ", "/changes"),
            typing("files back.\n> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.read("b.txt").unwrap(), "one\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (the agent could not answer: over its limit)\n\
         (stopping this turn; interrupt again to end the chat)\n\
         (stopped)\n\
         (The developer undid Fake's turn (\"two\") in the files, putting 1 file back as before \
         it: b.txt)\n\
         (The developer undid Fake's turn (\"one\") in the files, putting 1 file back as before \
         it: a.txt)\n"
    );
    let changed = "(this turn changed 1 file; /changes shows it and /undo puts it back)\n";
    let taken = "(/redo takes that back; each agent is told when it is next sent a message)\n";
    let asked = "? Put this file back? yes does; no leaves every file as it is\n";
    assert_eq!(
        hints,
        format!(
            "> {changed}\
             > {changed}\
             > Fake's turn (\"two\") changed 1 file:\n\
             \x20 changed  b.txt  +1 -1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > To put back what Fake's turn (\"two\") changed:\n\
             \x20 b.txt  goes back to how it was\n\
             {asked}\
             yes or no? {taken}\
             > To put back what Fake's turn (\"one\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             {asked}\
             yes or no? {taken}\
             > "
        )
    );
}

// What the person does to their repository between two turns, a commit say,
// is nothing to tell while the files stay as they are; and putting a turn's
// files back leaves that commit as it is.
#[test]
fn a_commit_between_turns_is_nothing_to_tell_and_is_left_as_it_is() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut steps = opening();
    steps.extend([
        prompt("edit"),
        shell("printf 'agent\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("again"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let committed = std::cell::RefCell::new(String::new());
    let (held, drawn, _, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "edit"),
            then("> ", || {
                checkout.git(&["commit", "--quiet", "-am", "the agent's"]);
                *committed.borrow_mut() = checkout.git(&["rev-parse", "HEAD"]);
                vec![line("again")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (The developer undid Fake's turn (\"edit\") in the files, putting 1 file back as before \
         it: a.txt)\n"
    );
    let rows = lines_of_record(&record);
    let told = rows.iter().filter(|row| row.get("told").is_some()).count();
    assert_eq!(told, 1, "{record}");
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.git(&["rev-parse", "HEAD"]), *committed.borrow());
    assert_eq!(checkout.git(&["status", "--porcelain"]), " M a.txt\n");
}

// A turn begun and ended with no snapshot that changes no file leaves
// nothing to tell once one can be taken, and the turn after is counted
// from the files as they are then.
#[test]
fn a_turn_with_no_snapshot_that_changes_nothing_leaves_nothing_to_tell() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let large = checkout.work().join("large.bin");
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("two"),
        done(4, "end_turn"),
        prompt("three"),
        shell("printf 'three\\n' >a.txt"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            then("> ", || {
                let made = std::fs::File::create(&large).unwrap();
                made.set_len((1 << 28) + 1).unwrap();
                vec![line("two")]
            }),
            then("> ", || {
                std::fs::remove_file(&large).unwrap();
                vec![line("three")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (no snapshot of the files here could be taken: the files here are more than 256 MiB \
         together)\n\
         (The developer undid Fake's turn (\"three\") in the files, putting 1 file back as \
         before it: a.txt)\n"
    );
    let changed = "(this turn changed 1 file; /changes shows it and /undo puts it back)\n";
    assert!(
        hints.starts_with(&format!(
            "> {changed}> > {changed}> To put back what Fake's turn (\"three\") changed:\n"
        )),
        "{hints}"
    );
    let rows = lines_of_record(&record);
    let told = rows.iter().filter(|row| row.get("told").is_some()).count();
    assert_eq!(told, 1, "{record}");
}

// A chat that is not recorded keeps no snapshots, and each command that
// needs one says so.
#[test]
fn a_chat_that_is_not_recorded_keeps_no_snapshots_and_says_so() {
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/changes"),
            line("/undo"),
            line("/redo"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    let none = "(no snapshot of the files here: this chat keeps none)\n";
    assert_eq!(drawn, format!("Fake 1.0\n{none}{none}{none}"));
}

// A snapshot that can no longer be taken once a message was shown for a yes
// is said when the yes is given: the turn is not counted from the files as
// they were seen before the question, and what it changed is told with
// nothing to say that it did.
#[test]
fn a_snapshot_that_cannot_be_taken_after_a_yes_is_said_then() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("b.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, _, _) = chat_in(
        &checkout,
        steps,
        vec![typing("> ", "go"), then("> ", || vec![Event::InputClosed])],
    );
    held.unwrap();

    let large = checkout.work().join("large.bin");
    let mut steps = opening();
    steps.extend([
        expect_all(&[r#""method":"session/prompt""#, r#""text":"next""#]),
        shell("/bin/rm large.bin"),
        shell("printf 'two\\n' >b.txt"),
        chunk("did next"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "next"),
            then("yes or no? ", || {
                let made = std::fs::File::create(&large).unwrap();
                made.set_len((1 << 28) + 1).unwrap();
                vec![line("yes")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "no"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert!(
        counted(&drawn).ends_with(
            "(no snapshot of the files here could be taken: the files here are more than 256 \
             MiB together)\n\
             (Fake was sent N characters to catch it up)\n\
             did next\n\
             (Files here changed in an agent's turn or outside one, with no snapshot of them \
             taken then to say which: changed b.txt)\n\
             (no file was put back)\n"
        ),
        "{drawn}"
    );
    // Only the first turn is one to put back.
    assert!(
        hints.ends_with(
            "yes or no? > To put back what Fake's turn (\"go\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? > "
        ),
        "{hints}"
    );
    let rows = lines_of_record(&record);
    let covered: Vec<bool> = rows
        .iter()
        .filter(|row| row.get("by").is_some())
        .map(|row| row.get("snapshot").is_some())
        .collect();
    assert_eq!(covered, [true, true, false, true], "{record}");
}

// A turn begun with no snapshot that ends with the files as they were last
// seen changed nothing in all: what changes after it changed outside a turn.
#[test]
fn a_turn_begun_unseen_that_ends_as_the_files_were_last_seen_hides_nothing() {
    const OUTSIDE: &str = "Files here changed outside any agent's turn, by the developer or a \
                           program of theirs: added c.txt";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let large = checkout.work().join("large.bin");
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("two"),
        shell("/bin/rm large.bin"),
        done(4, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!("- {OUTSIDE}\\n"),
            r#""text":"three""#,
        ]),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            then("> ", || {
                let made = std::fs::File::create(&large).unwrap();
                made.set_len((1 << 28) + 1).unwrap();
                vec![line("two")]
            }),
            then("> ", || {
                checkout.write("c.txt", "mine\n");
                vec![line("three")]
            }),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             (no snapshot of the files here could be taken: the files here are more than 256 \
             MiB together)\n\
             ({OUTSIDE})\n\
             (Fake was sent N characters to catch it up)\n"
        )
    );
    assert_eq!(hints.matches("(this turn changed ").count(), 1, "{hints}");
    let rows = lines_of_record(&record);
    let covered: Vec<bool> = rows
        .iter()
        .filter(|row| row.get("by").is_some())
        .map(|row| row.get("snapshot").is_some())
        .collect();
    assert_eq!(covered, [true, true, false, true, true, true], "{record}");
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

/// Deletes from the store of the chat in `checkout` the list of files the
/// snapshot `tree` is, as a store that lost a part of itself has it.
fn lose(checkout: &Checkout, tree: &str) {
    let (folder, file) = tree.split_at(2);
    let objects = checkout.0.join("chats").join("one.files").join("objects");
    std::fs::remove_file(objects.join(folder).join(file)).unwrap();
}

// Snapshots that can no longer be read are said to be so wherever one is
// wanted, and nothing is asked or put back from them; the turns after are
// shown and put back as ever.
#[test]
fn snapshots_that_can_no_longer_be_read_are_said_and_nothing_is_put_back_from_them() {
    const OUTSIDE: &str = "Files here changed outside any agent's turn, by the developer or a \
                           program of theirs: which ones could not be read";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!("- {OUTSIDE}\\n"),
            r#""text":"next""#,
        ]),
        shell("printf 'four\\n' >a.txt"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let first = std::cell::RefCell::new(String::new());
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            then("> ", || {
                let taken = snapshots(&checkout);
                assert_eq!(taken.len(), 2, "{taken:?}");
                lose(&checkout, &taken[0]);
                first.borrow_mut().clone_from(&taken[0]);
                vec![line("/changes")]
            }),
            typing("> ", "/changes a.txt"),
            typing("> ", "/undo"),
            then("> ", || {
                lose(&checkout, &snapshots(&checkout)[1]);
                checkout.write("a.txt", "three\n");
                vec![line("/changes")]
            }),
            typing("> ", "next"),
            typing("> ", "/changes"),
            typing("> ", "/undo"),
            then("yes or no? ", || {
                let taken = snapshots(&checkout);
                assert_eq!(taken.len(), 5, "{taken:?}");
                assert_eq!(taken[2], taken[3]);
                lose(&checkout, &taken[3]);
                vec![line("yes")]
            }),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "four\n");
    // Git's own words for a snapshot its store lacks.
    let unread = format!(
        "(the snapshots for that could not be read: git: fatal: bad object {})\n",
        first.borrow()
    );
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             ({OUTSIDE})\n\
             (Fake was sent N characters to catch it up)\n\
             (nothing was put back: git: fatal: not a tree object)\n"
        )
    );
    assert_eq!(
        hints,
        format!(
            "> (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > {unread}> {unread}> {unread}> {unread}\
             > (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > Fake's turn (\"next\") changed 1 file:\n\
             \x20 changed  a.txt  +1 -1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > To put back what Fake's turn (\"next\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? > "
        )
    );
}

// Files are not put back when no snapshot of them can be taken first, which
// is said with why, once; they are put back when one can be.
#[test]
fn files_are_not_put_back_when_no_snapshot_of_them_can_be_taken_first() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let large = checkout.work().join("large.bin");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("next"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            typing("> ", "/undo"),
            then("yes or no? ", || {
                let made = std::fs::File::create(&large).unwrap();
                made.set_len((1 << 28) + 1).unwrap();
                vec![line("yes")]
            }),
            then("> ", || {
                assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
                vec![line("next")]
            }),
            then("> ", || {
                std::fs::remove_file(&large).unwrap();
                vec![line("/undo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (nothing was put back: no snapshot of the files could be taken first: the files here \
         are more than 256 MiB together)\n\
         (The developer undid Fake's turn (\"go\") in the files, putting 1 file back as before \
         it: a.txt)\n"
    );
    let asked = "> To put back what Fake's turn (\"go\") changed:\n\
                 \x20 a.txt  goes back to how it was\n\
                 ? Put this file back? yes does; no leaves every file as it is\n\
                 yes or no? ";
    assert_eq!(
        hints,
        format!(
            "> (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             {asked}> {asked}\
             (/redo takes that back; each agent is told when it is next sent a message)\n\
             > "
        )
    );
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
const CHECK_ASK: &str = "\nCheck that change against what the developer asked for. Report what \
    is wrong in it or missing from it: a mistake, something asked for and not done, something \
    it breaks. Leave out style, and what you would only have done differently.\n\n\
    Say first what you needed to run and could not, if anything: a test, say. Then end your \
    answer in this form, with nothing after it:\n\
    FINDING <number>: <file>:<line>: <what is wrong, and why> (<sure, likely or unsure>)\n\
    CHECK: <findings or none>\n\
    Give one FINDING line for each thing you report, numbered from 1. End with `CHECK: \
    findings`, or with `CHECK: none` when you report nothing.\n";

/// What a checker is told and asked when it looks again.
const AGAIN_HEAD: &str = "(From Telmoni, a terminal chat a developer holds with their coding \
    agents. In a session before this one you checked a change made in it, and Fake, the agent \
    working there, was sent what you found. Its answer is below. You are in a copy of the project's files as they are now, made for this check: read them, \
    and run what you can, but change nothing, there or anywhere else.)\n";
const AGAIN_ASK: &str = "\nFor each finding, say whether it is settled: by a fix that is right, \
    or by an answer that convinces you. A fix that is wrong, or that breaks something, leaves \
    its finding disputed. Raise nothing new.\n\n\
    Say first what you needed to run and could not, if anything. Then end your answer in this \
    form, with nothing after it:\n\
    SETTLED <number>: <why>\n\
    DISPUTED <number>: <what is still wrong, and why the fix or the answer does not settle it>\n\
    CHECK: <settled or disputed>\n\
    Give one line for each finding. End with `CHECK: settled` only when every finding is \
    settled, and with `CHECK: disputed` otherwise.\n";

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

// A check sends another agent the task, what was said and what the turns
// changed; what it finds goes to the working agent, which fixes it; and the
// checker, sent that answer and what changed, settles it: one line says so.
// Each agent receives what the person was shown and the record keeps.
#[test]
fn a_check_whose_finding_is_fixed_is_settled_in_one_line() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = wrote_two();
    writer.extend([
        keeping(&got("fix")),
        shell("printf 'three\\n' >a.txt"),
        chunk("Right.\nFIXED 1: a.txt says three now\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let settled = "Check by checker · Small: Fake fixed or answered its 1 finding, and it takes \
                   each as settled";
    let (held, drawn, hints, record) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![
                look(&got("first"), FOUND),
                look(&got("second"), "SETTLED 1: it says three\nCHECK: settled\n"),
            ],
            drawn: vec![then("each as settled)\n", || vec![Event::InputClosed])],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
    let brief = format!(
        "{CHECK_HEAD}\n\
         The developer's opening message:\n\
         make a.txt say three\n\n\
         What was said in the chat, in order:\n\
         - The developer, to Fake: make a.txt say three\n\
         - Fake answered, in full:\n\
         It says two now.\n\n\
         The change to check: what differs now from before the first turn that changed a file \
         here.\n\
         \x20 changed  a.txt  +1 -1\n\
         diff --git a/a.txt b/a.txt\n\
         index 5626abf..f719efd 100644\n\
         --- a/a.txt\n\
         +++ b/a.txt\n\
         @@ -1 +1 @@\n\
         -one\n\
         +two\n\
         {CHECK_ASK}"
    );
    let again = format!(
        "{AGAIN_HEAD}\n\
         The developer's opening message:\n\
         make a.txt say three\n\n\
         What you found:\n\
         FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n\n\
         Fake answered:\n\
         Right.\n\
         FIXED 1: a.txt says three now\n\n\
         What changed in the files since your first look:\n\
         \x20 changed  a.txt  +1 -1\n\
         diff --git a/a.txt b/a.txt\n\
         index f719efd..2bdf67a 100644\n\
         --- a/a.txt\n\
         +++ b/a.txt\n\
         @@ -1 +1 @@\n\
         -two\n\
         +three\n\
         {AGAIN_ASK}"
    );
    // What each agent received is what was shown, and no more.
    assert_eq!(kept(&got("first")), [brief.as_str()]);
    assert_eq!(kept(&got("fix")), [TO_FIX]);
    assert_eq!(kept(&got("second")), [again.as_str()]);
    let sent = "Fake was sent what checker · Small found in its check, to fix or answer";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             It says two now.\n\
             [checker · Small · review #1 · finished]\n\
             \x20 | FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n\
             \x20 | CHECK: findings\n\
             ({sent})\n\
             Right.\n\
             FIXED 1: a.txt says three now\n\
             [checker · Small · review #2 · finished]\n\
             \x20 | SETTLED 1: it says three\n\
             \x20 | CHECK: settled\n\
             ({settled})\n"
        )
    );
    assert_eq!(
        hints,
        format!(
            "{CHANGED}{}\
             (review #1 · checker · starting)\n\
             (review #1 · checker · Small · working)\n\
             {CHANGED}\
             (review #2 · checker · starting)\n\
             (review #2 · checker · Small · working)\n",
            preview(&brief)
        )
    );
    let rows = lines_of_record(&record);
    assert_eq!(rows.len(), 13, "{record}");
    let (first, second) = ("check of what the turns changed", "check, second look");
    assert_eq!(
        rows[4],
        json!({ "reviewRun": 1, "reviewAgent": "checker", "reviewTask": first,
            "reviewSent": brief })
    );
    assert_eq!(rows[6]["reviewEnd"], "finished");
    assert_eq!(
        rows[7],
        json!({ "by": "developer", "to": "fake", "text": TO_FIX, "told": sent,
            "snapshot": snapshot(&rows[3]) })
    );
    assert_eq!(rows[8]["by"], "fake");
    assert_ne!(snapshot(&rows[8]), snapshot(&rows[7]));
    assert_eq!(
        rows[9],
        json!({ "reviewRun": 2, "reviewAgent": "checker", "reviewTask": second,
            "reviewSent": again })
    );
    assert_eq!(rows[11]["reviewEnd"], "finished");
    assert_eq!(rows[12], json!({ "told": settled }));
}

/// [`look`], the checker answering only once `release`, a FIFO, is written.
fn look_once_released(kept: &std::path::Path, release: &std::path::Path, said: &str) -> Vec<Step> {
    let mut steps = opening_offering(offering("small", &[("small", "Small")]));
    steps.extend([
        keeping(kept),
        shell(&format!("read -r go <'{}'", release.display())),
        chunk(said),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    steps
}

/// What is shown once the checker's first look is at work.
const LOOKING: &str = "(review #1 · checker · Small · working)\n";

// A finding the working agent answers and the checker still disputes is set
// out for the developer with both reasons and the lines it names. A line
// typed while the check went is held and then not sent, and the developer's
// next message takes the checker's last word to the working agent.
#[test]
fn a_finding_still_disputed_is_set_out_for_the_developer() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    support::fifo(&got("release"));
    let disputed =
        "Check by checker · Small: 1 of its 1 finding still disputed after Fake's answer";
    let mut writer = wrote_two();
    writer.extend([
        keeping(&got("fix")),
        shell("printf '2\\n' >a.txt"),
        chunk("FIXED 1: it says 2 now\n"),
        done(4, "end_turn"),
        expect_all(&[
            r#""text":"do as it says""#,
            "review #2 answered, in full:",
            "DISPUTED 1: 2 is not three",
            disputed,
        ]),
        // What it found first came in a message of its own, and is not told again.
        shell(r#"case "$line" in *"review #1 answered"*) exit 11;; esac"#),
        chunk("ok"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![
                look_once_released(&got("first"), &got("release"), FOUND),
                look(
                    &got("second"),
                    "DISPUTED 1: 2 is not three\nCHECK: disputed\n",
                ),
            ],
            drawn: vec![then("ok\n", || vec![Event::InputClosed])],
            beside: vec![
                typing(CHANGED, "/check"),
                then(LOOKING, || {
                    let typed = Event::Edited("now add tests".to_owned(), None);
                    vec![line("/runs"), typed]
                }),
                then("(held until this check ends)\n", || {
                    std::fs::write(got("release"), b"go\n").unwrap();
                    Vec::new()
                }),
                typing("(yours to settle", "do as it says"),
            ],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "2\n");
    assert_eq!(kept(&got("fix")), [TO_FIX]);
    let again = &kept(&got("second"))[0];
    assert!(
        again.contains(
            "\nFake answered:\nFIXED 1: it says 2 now\n\n\
             What changed in the files since your first look:\n\
             \x20 changed  a.txt  +1 -1\n\
             diff --git a/a.txt b/a.txt\n\
             index f719efd..0cfbf08 100644\n\
             --- a/a.txt\n\
             +++ b/a.txt\n\
             @@ -1 +1 @@\n\
             -two\n\
             +2\n\n\
             For each finding, say whether it is settled"
        ),
        "{again}"
    );
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             It says two now.\n\
             [checker · Small · review #1 · finished]\n\
             \x20 | FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n\
             \x20 | CHECK: findings\n\
             (Fake was sent what checker · Small found in its check, to fix or answer)\n\
             FIXED 1: it says 2 now\n\
             [checker · Small · review #2 · finished]\n\
             \x20 | DISPUTED 1: 2 is not three\n\
             \x20 | CHECK: disputed\n\
             ({disputed})\n\
             (Fake was sent N characters to catch it up)\n\
             ok\n"
        )
    );
    let shown = hints.split_once(LOOKING).unwrap().1;
    assert_eq!(
        shown,
        format!(
            "Writer · Fake · waiting on a check  \n\
             #1 · checker · Small · working  check of what the turns changed\n\
             (held until this check ends)\n\
             {CHANGED}\
             (review #2 · checker · starting)\n\
             (review #2 · checker · Small · working)\n\
             Finding 1, as checker · Small put it:\n\
             \x20 | a.txt:1: says two, and the developer asked for three (sure)\n\
             a.txt, around line 1, as it is now:\n\
             \x20 |    1  2\n\
             Fake said it fixed that:\n\
             \x20 | it says 2 now\n\
             checker · Small then said:\n\
             \x20 | 2 is not three\n\
             (1 held message was not sent)\n\
             (yours to settle: your next message goes to Fake, with what checker · Small last \
             said)\n"
        )
    );
}

// A check whose checker fails, is cut short, or answers in no form the chat
// can read says the change was not checked, and one that reports nothing
// says so, though a tool call came before its verdict: in none of them is
// the working agent sent anything, and the developer's next message tells
// it how the check went.
#[test]
fn a_check_that_did_not_run_to_a_verdict_never_says_nothing_was_found() {
    let cut_short = |kept: &std::path::Path| {
        let mut steps = opening_offering(offering("small", &[("small", "Small")]));
        steps.extend([keeping(kept), chunk(FOUND), done(3, "max_tokens")]);
        steps.push(Step::UntilInputCloses);
        steps
    };
    let after_a_read = |kept: &std::path::Path| {
        let mut steps = opening_offering(offering("small", &[("small", "Small")]));
        steps.extend([
            keeping(kept),
            chunk("Let me read a.txt."),
            update(
                "tool_call",
                json!({ "toolCallId": "t1", "kind": "read", "title": "Read a.txt" }),
            ),
            chunk("CHECK: none\n"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        steps
    };
    type Look = Box<dyn Fn(&std::path::Path) -> Vec<Vec<Step>>>;
    let cases: [(Look, &str); 7] = [
        (
            Box::new(|_| vec![vec![Step::Exit(1)]]),
            "Check by checker: the change was not checked: its review ended as: failed \
             (reviewer disconnected)",
        ),
        (
            Box::new(|_| Vec::new()),
            "Check by checker: the change was not checked: its review did not start",
        ),
        (
            Box::new(|kept| vec![look(kept, "Looks fine to me.")]),
            "Check by checker · Small: the change was not checked: its answer gave no verdict \
             this chat can read",
        ),
        (
            Box::new(|kept| vec![look(kept, "FINDING 1: a.txt:1: wrong\nCHECK: none\n")]),
            "Check by checker · Small: the change was not checked: its answer gave no verdict \
             this chat can read",
        ),
        (
            Box::new(move |kept| vec![cut_short(kept)]),
            "Check by checker · Small: the change was not checked: its review ended as: \
             max_tokens",
        ),
        (
            Box::new(|kept| vec![look(kept, "All as asked.\nCHECK: none\n")]),
            "Check by checker · Small: it found nothing to report in what the turns changed \
             (1 file)",
        ),
        (
            Box::new(move |kept| vec![after_a_read(kept)]),
            "Check by checker · Small: it found nothing to report in what the turns changed \
             (1 file)",
        ),
    ];
    for (looks, outcome) in cases {
        let checkout = says_one();
        let mut writer = wrote_two();
        writer.extend([
            expect_all(&[r#""text":"next""#, outcome]),
            chunk("heard"),
            done(4, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let said: &'static str = Box::leak(format!("({outcome})\n").into_boxed_str());
        let (held, drawn, hints, record) = chat_checking(
            &checkout,
            writer,
            vec![line(ASKED)],
            Checking {
                looks: looks(&checkout.0.join("first")),
                drawn: vec![
                    typing(said, "next"),
                    then("heard\n", || vec![Event::InputClosed]),
                ],
                beside: vec![typing(CHANGED, "/check")],
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        // Nothing went to the working agent but the developer's own message.
        assert!(!drawn.contains("to fix or answer"), "{drawn}");
        assert!(!hints.contains("review #2"), "{hints}");
        let rows = lines_of_record(&record);
        assert!(rows.contains(&json!({ "told": outcome })), "{record}");
        assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
    }
}

// An interrupt while the checker looks stops the check and not the chat,
// and so does stopping its review by number; a second interrupt before it
// has stopped ends the chat. A look told to stop is not gone on with, though
// its answer had just come.
#[test]
fn a_check_is_stopped_before_the_chat_is() {
    let stopped = "Check by checker · Small: the change was not checked: its review was stopped";
    let waiting = |kept: &std::path::Path| {
        let mut steps = opening_offering(offering("small", &[("small", "Small")]));
        steps.extend([keeping(kept), Step::UntilInputCloses]);
        steps
    };
    let said: &'static str = Box::leak(format!("({stopped})\n").into_boxed_str());
    for (stops, stopping) in [
        (
            Event::Interrupt,
            "(stopping this check; interrupt again to end the chat)\n",
        ),
        (line("/stop 1"), "(stopping review 1)\n"),
    ] {
        let checkout = says_one();
        let mut writer = wrote_two();
        writer.extend(telling_if_sent(4));
        let stops = std::cell::Cell::new(Some(stops));
        let (held, drawn, hints, _) = chat_checking(
            &checkout,
            writer,
            vec![line(ASKED)],
            Checking {
                looks: vec![waiting(&checkout.0.join("first"))],
                drawn: vec![then(said, || vec![Event::InputClosed])],
                beside: vec![
                    typing(CHANGED, "/check"),
                    then(LOOKING, || vec![stops.take().unwrap()]),
                ],
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        assert!(
            format!("{drawn}{hints}").contains(stopping),
            "{drawn}{hints}"
        );
        assert!(
            drawn.contains("[checker · Small · review #1 · stopped]\n"),
            "{drawn}"
        );
        assert!(!drawn.contains("SENT"), "{drawn}");
    }
    // Twice, before the look has stopped: the chat ends.
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.extend(telling_if_sent(4));
    let (held, drawn, _, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![waiting(&checkout.0.join("first"))],
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                then(LOOKING, || {
                    vec![Event::Interrupt, Event::Interrupt, read_on()]
                }),
            ],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        drawn.ends_with("(stopping this check; interrupt again to end the chat)\n"),
        "{drawn}"
    );
    // Told to stop between its answer and its end: what it found goes nowhere.
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.extend(telling_if_sent(4));
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&checkout.0.join("first"), FOUND)],
            drawn: vec![then(said, || vec![Event::InputClosed])],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |_| "yes",
            before_end: vec![line("/stop 1")],
        },
    );
    held.unwrap();
    assert!(hints.contains("(stopping review 1)\n"), "{hints}");
    assert!(
        drawn.contains("[checker · Small · review #1 · finished]\n"),
        "{drawn}"
    );
    assert!(!drawn.contains("SENT"), "{drawn}");
}

// A check starts only if the files are still as its brief was shown to say:
// one typed during a turn waits for the turn, and files that change before
// the yes start nothing, the change said.
#[test]
fn a_check_does_not_start_on_files_that_changed_after_they_were_shown() {
    let checkout = says_one();
    let release = checkout.0.join("release");
    support::fifo(&release);
    let mut writer = opening();
    writer.extend([
        prompt(ASKED),
        chunk("Working.\n"),
        shell(&format!("read -r go <'{}'", release.display())),
        shell("printf 'two\\n' >a.txt"),
        chunk("It says two now."),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: vec![typing("Working.\n", "/check")],
            beside: vec![
                then("(held until this turn ends)\n", || {
                    std::fs::write(&release, b"go\n").unwrap();
                    Vec::new()
                }),
                then("(the check did not start", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| {
                checkout.write("a.txt", "four\n");
                "yes"
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         Working.\n\
         It says two now.\n\
         (Files here changed outside any agent's turn, by the developer or a program of \
         theirs: changed a.txt)\n"
    );
    assert!(
        hints.starts_with(&format!(
            "(held until this turn ends)\n{CHANGED}Check with checker\n"
        )),
        "{hints}"
    );
    assert!(
        hints.ends_with(
            "no starts nothing\n\
             (the check did not start: the files changed after you were shown what would be \
             sent; /check shows them as they are now)\n"
        ),
        "{hints}"
    );
}

// A check waiting for its yes is listed as a check, not as a review.
#[test]
fn a_check_waiting_for_its_yes_is_listed_as_one() {
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                typing("no starts nothing\n", "/runs"),
                then("(check declined)\n", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| "no",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        hints.contains("\nCheck · checker · needs approval  check of what the turns changed\n"),
        "{hints}"
    );
}

// A check is another agent's look at what the turns changed: it is refused
// for the working agent, for a name that is no one agent's, and while no
// turn's change stands; a no starts nothing.
#[test]
fn a_check_with_nothing_or_nobody_to_check_is_refused() {
    let checkout = says_one();
    let mut writer = opening();
    writer.extend([
        prompt("go"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("back"),
        shell("printf 'one\\n' >a.txt"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_checking(
        &checkout,
        writer,
        vec![
            line("/check fake"),
            line("/check nobody"),
            line("/check"),
            line("go"),
        ],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check checker"),
                typing("(check declined)\n", "back"),
                typing(CHANGED, "/check"),
                then("as they were before them: nothing to check)\n", || {
                    vec![Event::InputClosed]
                }),
            ],
            answer: &mut |_| "no",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\n");
    let (before, after) = hints.split_once("Check with checker\n").unwrap();
    assert_eq!(
        before,
        format!(
            "(a check is another agent's look: Fake is the one working)\n\
             (no unique added agent by that name; use its full id)\n\
             (no turn in this chat has changed a file that a snapshot covers: nothing to check)\n\
             {CHANGED}"
        )
    );
    assert!(
        after.ends_with(&format!(
            "no starts nothing\n\
             (check declined)\n\
             {CHANGED}\
             (the files the turns changed are as they were before them: nothing to check)\n"
        )),
        "{after}"
    );
    assert!(!record.contains("reviewRun"), "{record}");

    // Where no snapshot is kept, nothing says what the turns changed.
    let plain = Checkout::plain();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let no_tree = "(no snapshot of the files here: this folder is not in a Git working tree)\n";
    let (held, _, hints, _) = chat_checking(
        &plain,
        writer,
        vec![line("/check")],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![then(no_tree, || vec![Event::InputClosed])],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(hints, no_tree);

    // No other agent, or several, or nobody at a prompt to say yes.
    let alone = says_one();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_in(
        &alone,
        writer,
        vec![
            typing("> ", "/check"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        hints,
        "> (a check is another agent's look, and you have added no other: telmoni agent add \
         <ID> adds one)\n> "
    );
    let among = says_one();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_in_among(
        &among,
        writer,
        vec![("one-acp", "One", Vec::new()), ("two", "Two", Vec::new())],
        vec![
            typing("> ", "/check"),
            typing("> ", "/check one"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        hints,
        "> (name the agent that checks, as /check <agent>: one, two)\n\
         > (starting a check requires approval at an interactive chat prompt)\n> "
    );
}

// What a check covers is what the turns changed, as those files are now: a
// file the developer alone changed is no part of it, and what they changed
// in a turn's file is.
#[test]
fn a_check_covers_the_files_the_turns_changed_as_they_are_now() {
    let checkout = says_one();
    let got = checkout.0.join("first");
    let mut writer = wrote_two();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                then(CHANGED, || {
                    checkout.write("other.txt", "theirs\n");
                    checkout.write("a.txt", "two\nmore\n");
                    vec![line("/check")]
                }),
                then("(check declined)\n", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| "no",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(!got.exists());
    let change = "  | The change to check: what differs now from before the first turn that \
                  changed a file here.\n\
                  \x20 |   changed  a.txt  +2 -1\n\
                  \x20 | diff --git a/a.txt b/a.txt\n\
                  \x20 | index 5626abf..2312e0b 100644\n\
                  \x20 | --- a/a.txt\n\
                  \x20 | +++ b/a.txt\n\
                  \x20 | @@ -1 +1,2 @@\n\
                  \x20 | -one\n\
                  \x20 | +two\n\
                  \x20 | +more\n\
                  \x20 | \n\
                  \x20 | Check that change against what the developer asked for.";
    assert!(hints.contains(change), "{hints}");
    // What the developer did is told as theirs, and is in no patch.
    assert!(
        hints.contains(
            "  | - Files here changed outside any agent's turn, by the developer or a program \
             of theirs: changed a.txt, added other.txt\n"
        ),
        "{hints}"
    );
    assert!(!hints.contains("b/other.txt"), "{hints}");
}

// An agent that has not been caught up is sent what a check found only on
// a yes, with what it missed shown first: a no sends nothing, and the check
// ends there, said as not finished.
#[test]
fn an_agent_not_yet_caught_up_is_sent_what_a_check_found_only_on_a_yes() {
    for send in ["yes", "no", "/quit"] {
        let checkout = says_one();
        let got = |name: &str| checkout.0.join(name);
        let mut first = wrote_two();
        first.push(Step::UntilInputCloses);
        let (held, _, _, _) = chat_in(
            &checkout,
            first,
            vec![typing("> ", ASKED), then("> ", || vec![Event::InputClosed])],
        );
        held.unwrap();

        let mut writer = opening();
        writer.extend([
            keeping(&got("fix")),
            shell("printf 'three\\n' >a.txt"),
            chunk("FIXED 1: a.txt says three now\n"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let unsent =
            "(Check by checker · Small not finished: what it found was not sent to Fake)\n";
        let asked = std::cell::Cell::new(0);
        let (held, drawn, hints, _) = chat_checking(
            &checkout,
            writer,
            vec![line("/check")],
            Checking {
                looks: vec![
                    look(&got("first"), FOUND),
                    look(&got("second"), "SETTLED 1: it says three\nCHECK: settled\n"),
                ],
                drawn: if send == "yes" {
                    vec![then("each as settled)\n", || vec![Event::InputClosed])]
                } else if send == "/quit" {
                    Vec::new()
                } else {
                    vec![
                        typing(unsent, "next"),
                        then("(nothing was sent; still Fake)\n", || {
                            vec![Event::InputClosed]
                        }),
                    ]
                },
                beside: Vec::new(),
                answer: &mut |_| {
                    asked.set(asked.get() + 1);
                    // The check is started, and then what it found is sent or not.
                    if asked.get() == 1 { "yes" } else { send }
                },
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        assert!(
            hints
                .contains("Before what the check found, Fake would be sent this to catch it up:\n"),
            "{hints}"
        );
        assert!(
            hints.contains(
                "? Send it to Fake? yes sends it with what the check found; no sends nothing\n"
            ),
            "{hints}"
        );
        if send == "/quit" {
            // Leaving at the question ends the check with it, and then the chat.
            assert!(!got("fix").exists());
            assert_eq!(asked.get(), 2);
            assert!(
                hints.ends_with("(the message shown for a yes was not sent)\n"),
                "{hints}"
            );
            assert!(drawn.ends_with(unsent), "{drawn}");
            continue;
        }
        if send == "no" {
            assert!(!got("fix").exists());
            assert!(
                drawn.ends_with(&format!(
                    "(nothing was sent; still Fake)\n{unsent}(nothing was sent; still Fake)\n"
                )),
                "{drawn}"
            );
            assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
            // Not sent, what it found is still among what Fake has missed.
            assert_eq!(asked.get(), 3);
            let before = "Before your message, Fake would be sent this to catch it up:\n";
            let missed = hints.split_once(before).unwrap().1;
            for told in [
                "not yours. The developer's message follows this note.)\n",
                "  | - checker · Small · review #1 answered, in full:\n",
                "  | FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n",
                "  | - Check by checker · Small not finished: what it found was not sent to Fake\n",
            ] {
                assert!(missed.contains(told), "{missed}");
            }
            continue;
        }
        assert_eq!(asked.get(), 2);
        let sent = kept(&got("fix"));
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert!(
            sent[0].contains("- Fake answered, in full:\nIt says two now.\n"),
            "{sent:?}"
        );
        // What was found is in the message, and not in what catches it up,
        // which says whose message follows it.
        assert!(!sent[0].contains("FINDING 1"), "{sent:?}");
        assert!(
            sent[0].contains("not yours. What a check found follows this note.)\n"),
            "{sent:?}"
        );
        assert_eq!(sent[1], TO_FIX);
        assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
    }
}

// A check that must ask before it sends what it found is not cut off by a
// chat that waits for it to leave: the question is asked and the check goes
// on from the answer. Where the input has closed nobody is left to answer,
// and the check ends there, said as not finished.
#[test]
fn a_check_that_asks_before_it_sends_what_it_found_is_not_cut_off() {
    let question = "? Send it to Fake? yes sends it with what the check found; no sends nothing\n";
    let unsent = "(Check by checker · Small not finished: what it found was not sent to Fake)\n";
    // A chat reopened: its working agent has not been caught up.
    let reopened = || {
        let checkout = says_one();
        let mut first = wrote_two();
        first.push(Step::UntilInputCloses);
        let (held, _, _, _) = chat_in(
            &checkout,
            first,
            vec![typing("> ", ASKED), then("> ", || vec![Event::InputClosed])],
        );
        held.unwrap();
        checkout
    };
    let fixing = |kept: &std::path::Path| {
        let mut writer = opening();
        writer.extend([
            keeping(kept),
            shell("printf 'three\\n' >a.txt"),
            chunk("FIXED 1: a.txt says three now\n"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        writer
    };

    for send in ["yes", "no"] {
        let checkout = reopened();
        let got = |name: &str| checkout.0.join(name);
        support::fifo(&got("release"));
        let asked = std::cell::Cell::new(0);
        let (held, drawn, hints, _) = chat_checking(
            &checkout,
            fixing(&got("fix")),
            vec![line("/check")],
            Checking {
                looks: vec![
                    look_once_released(&got("first"), &got("release"), FOUND),
                    look(&got("second"), "SETTLED 1: it says three\nCHECK: settled\n"),
                ],
                drawn: Vec::new(),
                beside: vec![
                    typing(LOOKING, "/quit"),
                    then("(the chat ends after this check)\n", || {
                        std::fs::write(got("release"), b"go\n").unwrap();
                        Vec::new()
                    }),
                ],
                answer: &mut |question| {
                    if question == "wait or stop? " {
                        return "wait";
                    }
                    asked.set(asked.get() + 1);
                    // The check is started, and then what it found is sent or not.
                    if asked.get() == 1 { "yes" } else { send }
                },
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        assert!(hints.contains(question), "{hints}");
        assert_eq!(asked.get(), 2, "{hints}");
        if send == "yes" {
            assert_eq!(kept(&got("fix")).last().unwrap(), TO_FIX);
            assert!(drawn.ends_with(SETTLED), "{drawn}");
            assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
        } else {
            assert!(!got("fix").exists());
            assert!(drawn.ends_with(unsent), "{drawn}");
        }
    }

    // The input closes while the checker looks.
    let checkout = reopened();
    let got = |name: &str| checkout.0.join(name);
    let (held, drawn, hints, record) = chat_checking(
        &checkout,
        fixing(&got("fix")),
        vec![line("/check")],
        Checking {
            looks: vec![look(&got("first"), FOUND)],
            drawn: Vec::new(),
            beside: Vec::new(),
            answer: &mut |_| "yes",
            before_end: vec![Event::InputClosed],
        },
    );
    held.unwrap();
    assert!(hints.ends_with(question), "{hints}");
    assert!(!got("fix").exists());
    assert!(drawn.ends_with(unsent), "{drawn}");
    let rows = lines_of_record(&record);
    let told = json!({ "told": unsent.trim_end().trim_matches(['(', ')']) });
    assert_eq!(rows.last(), Some(&told), "{record}");
}

// A check asked for while a change of model settles waits as any line does:
// what it would send is put together once the message that went with the
// change has had its turn.
#[test]
fn a_check_asked_for_while_a_model_is_changed_waits_as_any_line_does() {
    let checkout = says_one();
    let models = [("alpha", "Alpha"), ("beta", "Beta")];
    let mut writer = opening_offering(offering("alpha", &models));
    writer.extend([
        prompt(ASKED),
        shell("printf 'two\\n' >a.txt"),
        chunk("It says two now."),
        done(3, "end_turn"),
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"beta""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 4,
            "result": { "configOptions": offering("beta", &models) } })),
        prompt("and b.txt"),
        shell("printf 'b\\n' >b.txt"),
        chunk("Added."),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                then(CHANGED, || vec![line("/beta and b.txt"), line("/check")]),
                then("(check declined)\n", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| "no",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\nIt says two now.\n(model: Beta)\nAdded.\n");
    // The turn that followed the change is part of what was shown.
    assert!(
        hints.contains("  | diff --git a/b.txt b/b.txt\n"),
        "{hints}"
    );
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

/// A look that waits to be stopped, having kept what it was asked in `kept`.
fn look_until_stopped(kept: &std::path::Path) -> Vec<Step> {
    let mut steps = opening_offering(offering("small", &[("small", "Small")]));
    steps.extend([keeping(kept), Step::UntilInputCloses]);
    steps
}

/// A second look that takes the one finding of [`FOUND`] as settled.
fn settles(kept: &std::path::Path) -> Vec<Step> {
    look(kept, "SETTLED 1: it says three\nCHECK: settled\n")
}

/// What is drawn when the one finding of [`FOUND`] is settled.
const SETTLED: &str = "(Check by checker · Small: Fake fixed or answered its 1 finding, and it \
    takes each as settled)\n";

/// What a line the chat draws in brackets says, as the record keeps it and
/// an agent is told it.
fn told_of(drawn: &str) -> &str {
    let said = drawn.strip_prefix('(');
    said.and_then(|said| said.strip_suffix(")\n")).unwrap()
}

/// What is drawn when the working agent's turn on a check's findings does
/// not run to its end.
const EARLY: &str =
    "(Check by checker · Small not finished: Fake's turn on what it found ended early)\n";

// Leaving while a check goes asks whether to wait for it or to stop it, the
// check named as what is going: waited for, it runs to its end first, and
// stopped, at a look or in the working agent's turn, it says it did not.
#[test]
fn leaving_during_a_check_waits_for_it_or_stops_it() {
    let going = "? Still going: this check. wait ends the chat when that has finished; stop \
                 stops it first\n";
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    support::fifo(&got("release"));
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        fixes(
            "FIXED 1: a.txt says three now\n",
            vec![Step::UntilInputCloses],
        ),
        vec![line(ASKED)],
        Checking {
            looks: vec![
                look_once_released(&got("first"), &got("release"), FOUND),
                settles(&got("second")),
            ],
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                typing(LOOKING, "/quit"),
                then("(the chat ends after this check)\n", || {
                    std::fs::write(got("release"), b"go\n").unwrap();
                    Vec::new()
                }),
            ],
            answer: &mut |asked| {
                if asked == "wait or stop? " {
                    "wait"
                } else {
                    "yes"
                }
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        hints.contains(&format!("{going}(the chat ends after this check)\n")),
        "{hints}"
    );
    assert!(drawn.ends_with(SETTLED), "{drawn}");
    assert_eq!(checkout.read("a.txt").unwrap(), "three\n");

    // Stopped while its checker looks.
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.extend(telling_if_sent(4));
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look_until_stopped(&checkout.0.join("first"))],
            drawn: Vec::new(),
            beside: vec![typing(CHANGED, "/check"), typing(LOOKING, "/quit")],
            answer: &mut |asked| {
                if asked == "wait or stop? " {
                    "stop"
                } else {
                    "yes"
                }
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        hints.ends_with(&format!(
            "{going}(stopping this check; the chat ends after)\n"
        )),
        "{hints}"
    );
    assert!(
        drawn.ends_with(
            "[checker · Small · review #1 · stopped]\n\
             (Check by checker · Small: the change was not checked: its review was stopped)\n"
        ),
        "{drawn}"
    );

    // Stopped in the working agent's turn on what was found.
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.extend([
        expect(r#""text":"Check by checker · Small: fix or answer its "#),
        chunk("Looking.\n"),
        expect(r#""method":"session/cancel""#),
        done(4, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&checkout.0.join("first"), FOUND)],
            drawn: vec![typing("Looking.\n", "/quit")],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |asked| {
                if asked == "wait or stop? " {
                    "stop"
                } else {
                    "yes"
                }
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        hints.ends_with(&format!(
            "{going}(stopping this check; the chat ends after)\n"
        )),
        "{hints}"
    );
    assert!(drawn.ends_with(EARLY), "{drawn}");
    assert!(!hints.contains("review #2"), "{hints}");
}

// The working agent's turn on what a check found, stopped or failed or cut
// short, ends the check: its checker does not look again at half an answer,
// and the next message tells the agent the check was not finished.
#[test]
fn a_check_ends_where_the_working_agents_turn_on_it_does_not_finish() {
    let failed = Step::Send(json!({ "jsonrpc": "2.0", "id": 4,
        "error": { "code": -32603, "message": "over its limit" } }));
    for (interrupt, ends) in [
        (true, done(4, "cancelled")),
        (true, done(4, "end_turn")),
        (false, failed),
        (false, done(4, "max_tokens")),
    ] {
        let checkout = says_one();
        let mut writer = wrote_two();
        writer.extend([
            expect(r#""text":"Check by checker · Small: fix or answer its "#),
            shell("printf 'three\\n' >a.txt"),
            chunk("FIXED 1: a.txt says three now\n"),
        ]);
        if interrupt {
            writer.push(expect(r#""method":"session/cancel""#));
        }
        writer.extend([
            ends,
            expect_all(&[r#""text":"next""#, told_of(EARLY)]),
            chunk("heard"),
            done(5, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let mut drawn = vec![
            typing(EARLY, "next"),
            then("heard\n", || vec![Event::InputClosed]),
        ];
        if interrupt {
            drawn.insert(
                0,
                then("FIXED 1: a.txt says three now\n", || vec![Event::Interrupt]),
            );
        }
        let (held, drawn, hints, record) = chat_checking(
            &checkout,
            writer,
            vec![line(ASKED)],
            Checking {
                looks: vec![look(&checkout.0.join("first"), FOUND)],
                drawn,
                beside: vec![typing(CHANGED, "/check")],
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        assert!(!hints.contains("review #2"), "{hints}");
        assert!(!record.contains("second look"), "{record}");
        assert_eq!(drawn.matches(EARLY).count(), 1, "{drawn}");
    }
}

// A second look that fails, is stopped, does not start, or answers in no
// form the chat can read leaves the check not finished, and never settled:
// so does a verdict its own lines contradict, or a dispute it gives no
// reason for. One that settles each finding in the form asked is taken so,
// whatever it says around that.
#[test]
fn a_second_look_that_gives_no_verdict_settles_nothing() {
    const UNREAD: &str = "Check by checker · Small not finished: its second look gave no \
        verdict this chat can read";
    type Second = Box<dyn Fn(&std::path::Path) -> Option<Vec<Step>>>;
    let said = |said: &'static str| -> Second { Box::new(move |kept| Some(look(kept, said))) };
    let cases: [(Second, bool, &str); 9] = [
        (
            Box::new(|_| Some(vec![Step::Exit(1)])),
            false,
            "Check by checker · Small not finished: its second look ended as: failed (reviewer \
             disconnected); Fake's answer to its 1 finding stands unread",
        ),
        (
            Box::new(|kept| Some(look_until_stopped(kept))),
            true,
            "Check by checker · Small not finished: its second look was stopped; Fake's answer \
             to its 1 finding stands unread",
        ),
        (
            Box::new(|_| None),
            false,
            "Check by checker · Small not finished: its second look did not start",
        ),
        (said("SETTLED 1: it says three\n"), false, UNREAD),
        (said("It all looks right now.\n"), false, UNREAD),
        (
            said("DISPUTED 1: it still says two\nCHECK: settled\n"),
            false,
            UNREAD,
        ),
        (said("CHECK: disputed\n"), false, UNREAD),
        (said("CHECK: settled\n"), false, UNREAD),
        (
            said("Read it again.\n\n- **SETTLED 1:** it says three\n\n**CHECK: settled.**\n"),
            false,
            told_of(SETTLED),
        ),
    ];
    for (second, stops, outcome) in cases {
        let checkout = says_one();
        let got = |name: &str| checkout.0.join(name);
        let mut looks = vec![look(&got("first"), FOUND)];
        looks.extend(second(&got("second")));
        let shown: &'static str = Box::leak(format!("({outcome})\n").into_boxed_str());
        let mut beside = vec![typing(CHANGED, "/check")];
        if stops {
            beside.push(then("(review #2 · checker · Small · working)\n", || {
                vec![Event::Interrupt]
            }));
        }
        let (held, drawn, _, record) = chat_checking(
            &checkout,
            fixes(
                "FIXED 1: a.txt says three now\n",
                vec![
                    expect_all(&[r#""text":"next""#, outcome]),
                    chunk("heard"),
                    done(5, "end_turn"),
                    Step::UntilInputCloses,
                ],
            ),
            vec![line(ASKED)],
            Checking {
                looks,
                drawn: vec![
                    typing(shown, "next"),
                    then("heard\n", || vec![Event::InputClosed]),
                ],
                beside,
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        assert_eq!(drawn.matches("(Check by ").count(), 1, "{drawn}");
        let rows = lines_of_record(&record);
        assert!(rows.contains(&json!({ "told": outcome })), "{record}");
        // What the working agent did stands, checked again or not.
        assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
    }
}

// A checker that lists more findings than are passed on has the first of
// them passed on, which is said. The ones the working agent marked no
// answer to, and the ones the second look said no more of, are set out so.
#[test]
fn the_findings_passed_on_are_capped_and_each_is_set_out_as_it_stands() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    let mut found = String::new();
    for number in 1..=21 {
        found.push_str(&format!(
            "FINDING {number}: a.txt:{number}: thing {number} (likely)\n"
        ));
    }
    found.push_str("CHECK: findings\n");
    let mut writer = wrote_two();
    writer.extend([
        keeping(&got("fix")),
        chunk("FIXED 2: done\nANSWER 3: it stands\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![
                look(&got("first"), &found),
                look(
                    &got("second"),
                    "SETTLED 2: yes\nDISPUTED 3: it does not\nCHECK: disputed\n",
                ),
            ],
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                then("(yours to settle", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        drawn.contains("(check: checker · Small listed 21 findings: the first 20 are passed on)\n"),
        "{drawn}"
    );
    let sent = &kept(&got("fix"))[0];
    assert!(
        sent.starts_with("Check by checker · Small: fix or answer its 20 findings\n"),
        "{sent}"
    );
    assert!(
        sent.contains("\nFINDING 20: a.txt:20: thing 20 (likely)\n\nFor each"),
        "{sent}"
    );
    let again = &kept(&got("second"))[0];
    assert!(again.contains("\nFINDING 20: a.txt:20: thing 20 (likely)\n\nFake answered:\n"));
    assert!(
        again.contains(
            "\nWhat changed in the files since your first look:\nNo file has changed.\n\n\
             For each finding, say whether it is settled"
        ),
        "{again}"
    );
    assert!(
        !format!("{sent}{again}").contains("thing 21"),
        "{sent}{again}"
    );
    assert!(
        drawn.ends_with(
            "(Check by checker · Small: 19 of its 20 findings still disputed after Fake's \
             answer)\n"
        ),
        "{drawn}"
    );
    // The one it settled is not set out; each other is, as far as it was answered.
    assert!(!hints.contains("Finding 2, as"), "{hints}");
    assert!(
        hints.contains(
            "Finding 1, as checker · Small put it:\n\
             \x20 | a.txt:1: thing 1 (likely)\n\
             a.txt, around line 1, as it is now:\n\
             \x20 |    1  two\n\
             Fake marked no answer to it.\n\
             checker · Small said no more of it.\n\
             Finding 3, as checker · Small put it:\n\
             \x20 | a.txt:3: thing 3 (likely)\n\
             Fake answered:\n\
             \x20 | it stands\n\
             checker · Small then said:\n\
             \x20 | it does not\n\
             Finding 4, as checker · Small put it:\n"
        ),
        "{hints}"
    );
}

// A check asked for while one goes waits for it, as a message typed during
// the working agent's turn on what was found does. The second is shown what
// the first came to, told as the chat tells it, and the change of every
// turn so far.
#[test]
fn a_second_check_waits_for_the_first_and_is_told_how_it_went() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    support::fifo(&got("release"));
    let mut writer = wrote_two();
    writer.extend([
        expect(r#""text":"Check by checker · Small: fix or answer its "#),
        chunk("Right.\n"),
        shell(&format!("read -r go <'{}'", got("release").display())),
        shell("printf 'three\\n' >a.txt"),
        chunk("FIXED 1: a.txt says three now\n"),
        done(4, "end_turn"),
        expect_all(&[r#""text":"and b""#, told_of(SETTLED)]),
        chunk("heard"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&got("first"), FOUND), settles(&got("second"))],
            drawn: vec![
                then("Right.\n", || {
                    let typed = Event::Edited("and b".to_owned(), None);
                    vec![line("/runs"), line("/check"), typed]
                }),
                then("heard\n", || vec![Event::InputClosed]),
            ],
            beside: vec![
                typing(CHANGED, "/check"),
                then(
                    "(held until this check ends)\n(held until this check ends)\n",
                    || {
                        std::fs::write(got("release"), b"go\n").unwrap();
                        Vec::new()
                    },
                ),
            ],
            answer: &mut {
                let mut asked = 0;
                move |_| {
                    asked += 1;
                    if asked == 1 { "yes" } else { "no" }
                }
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    // The turn is named by the first line of what the check sent.
    assert!(
        hints.contains(
            "Writer · Fake · working  Check by checker · Small: fix or answer its 1 finding\n\
             #1 · checker · Small · finished  check of what the turns changed\n\
             (held until this check ends)\n"
        ),
        "{hints}"
    );
    let second = hints.rsplit_once("Check with checker\n").unwrap().1;
    let brief = format!(
        "{CHECK_HEAD}\n\
         The developer's opening message:\n\
         make a.txt say three\n\n\
         What was said in the chat, in order:\n\
         - The developer, to Fake: make a.txt say three\n\
         - Fake answered, beginning: It says two now.\n\
         - checker · Small · review #1 answered, beginning: Review question: check of what the \
         turns changed\n\
         finished\n\
         FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n\
         CHECK: findings\n\
         - Fake was sent what checker · Small found in its check, to fix or answer\n\
         - Fake answered, beginning: Right.\n\
         - checker · Small · review #2 answered, in full:\n\
         Review question: check, second look\n\
         finished\n\
         SETTLED 1: it says three\n\
         CHECK: settled\n\
         - Check by checker · Small: Fake fixed or answered its 1 finding, and it takes each as \
         settled\n\n\
         The change to check: what differs now from before the first turn that changed a file \
         here.\n\
         \x20 changed  a.txt  +1 -1\n\
         diff --git a/a.txt b/a.txt\n\
         index 5626abf..2bdf67a 100644\n\
         --- a/a.txt\n\
         +++ b/a.txt\n\
         @@ -1 +1 @@\n\
         -one\n\
         +three\n\
         {CHECK_ASK}"
    );
    let shown = preview(&brief);
    let shown = shown.strip_prefix("Check with checker\n").unwrap();
    assert_eq!(second, format!("{shown}(check declined)\n"));
}

// A question the working agent asks in its turn on what a check found is
// the person's to answer, as in any turn, and the check goes on from there.
#[test]
fn a_question_asked_in_the_turn_on_what_a_check_found_is_answered() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = wrote_two();
    writer.extend([
        expect(r#""text":"Check by checker · Small: fix or answer its "#),
        permission("p1", "Write a.txt"),
        expect_all(&[r#""id":"p1""#, r#""optionId":"allow""#]),
        shell("printf 'three\\n' >a.txt"),
        chunk("FIXED 1: a.txt says three now\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, _, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&got("first"), FOUND), settles(&got("second"))],
            drawn: vec![then(SETTLED, || vec![Event::InputClosed])],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |asked| if asked == "choice? " { "1" } else { "yes" },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(drawn.ends_with(SETTLED), "{drawn}");
    assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
}

// A check that cannot take a snapshot of the files does not go on: none at
// the yes starts nothing, and none after the working agent's turn sends the
// checker no second look at files nothing says the state of.
#[test]
fn a_check_does_not_go_on_without_a_snapshot_of_the_files() {
    const LARGE: &str = "the files here are more than 256 MiB together";
    let grow = |checkout: &Checkout| {
        let made = std::fs::File::create(checkout.work().join("large.bin")).unwrap();
        made.set_len((1 << 28) + 1).unwrap();
    };
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.extend(telling_if_sent(4));
    let (held, drawn, hints, record) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                then("(the check did not start", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| {
                grow(&checkout);
                "yes"
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        hints.ends_with(&format!(
            "(the check did not start: no snapshot of the files here could be taken: {LARGE})\n"
        )),
        "{hints}"
    );
    assert!(!drawn.contains("SENT"), "{drawn}");
    assert!(!record.contains("reviewRun"), "{record}");

    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    support::fifo(&got("release"));
    let mut writer = wrote_two();
    writer.extend([
        expect(r#""text":"Check by checker · Small: fix or answer its "#),
        chunk("Right.\n"),
        shell(&format!("read -r go <'{}'", got("release").display())),
        chunk("FIXED 1: a.txt says three now\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let unseen = format!(
        "(Check by checker · Small not finished: no snapshot of the files could be taken after \
         Fake's turn: {LARGE})\n"
    );
    let unseen: &'static str = Box::leak(unseen.into_boxed_str());
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&got("first"), FOUND)],
            drawn: vec![
                then("Right.\n", || {
                    grow(&checkout);
                    std::fs::write(got("release"), b"go\n").unwrap();
                    Vec::new()
                }),
                then(unseen, || vec![Event::InputClosed]),
            ],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(drawn.ends_with(unseen), "{drawn}");
    assert!(!hints.contains("review #2"), "{hints}");
}

// A check's verdict is of the files as its checker saw them. Where they
// changed while it looked, or no snapshot can say whether they did, the
// line that ends the check says so after what changed is told, and lines
// set out for a dispute are said to be as the checker saw them.
#[test]
fn a_check_says_when_the_files_changed_while_its_checker_looked() {
    const OUTSIDE: &str =
        "Files here changed outside any agent's turn, by the developer or a program of theirs";
    const LARGE: &str = "the files here are more than 256 MiB together";

    /// A check whose first look reports nothing, `meanwhile` done while it
    /// looks: what the chat drew, and what the working agent is sent next.
    fn first_look(meanwhile: &dyn Fn(&Checkout)) -> (String, Vec<String>) {
        let checkout = says_one();
        let got = |name: &str| checkout.0.join(name);
        support::fifo(&got("release"));
        let mut writer = wrote_two();
        writer.extend([
            keeping(&got("next")),
            chunk("heard"),
            done(4, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let (held, drawn, _, _) = chat_checking(
            &checkout,
            writer,
            vec![line(ASKED)],
            Checking {
                looks: vec![look_once_released(
                    &got("first"),
                    &got("release"),
                    "CHECK: none\n",
                )],
                drawn: vec![
                    typing(
                        "nothing to report in what the turns changed (1 file)",
                        "next",
                    ),
                    then("heard\n", || vec![Event::InputClosed]),
                ],
                beside: vec![
                    typing(CHANGED, "/check"),
                    then(LOOKING, || {
                        meanwhile(&checkout);
                        std::fs::write(got("release"), b"go\n").unwrap();
                        Vec::new()
                    }),
                ],
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        (counted(&drawn), kept(&got("next")))
    }

    /// A check whose working agent makes `a.txt` say `fix` and says `said`,
    /// and whose second look answers `verdict`, `meanwhile` done while it
    /// looks: what the chat drew and showed beside that, to its end once
    /// `last` is drawn.
    fn second_look(
        (fix, said, verdict): (&str, &str, &str),
        last: &'static str,
        meanwhile: &dyn Fn(&Checkout),
    ) -> (String, String) {
        let checkout = says_one();
        let got = |name: &str| checkout.0.join(name);
        support::fifo(&got("release"));
        let mut writer = wrote_two();
        writer.extend([
            expect(r#""text":"Check by checker · Small: fix or answer its "#),
            shell(&format!("printf '{fix}\\n' >a.txt")),
            chunk(said),
            done(4, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let (held, drawn, hints, _) = chat_checking(
            &checkout,
            writer,
            vec![line(ASKED)],
            Checking {
                looks: vec![
                    look(&got("first"), FOUND),
                    look_once_released(&got("second"), &got("release"), verdict),
                ],
                drawn: vec![then(last, || vec![Event::InputClosed])],
                beside: vec![
                    typing(CHANGED, "/check"),
                    then("(review #2 · checker · Small · working)\n", || {
                        meanwhile(&checkout);
                        std::fs::write(got("release"), b"go\n").unwrap();
                        Vec::new()
                    }),
                ],
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        (drawn, hints)
    }

    // A file the turns changed is changed again while the first look goes.
    let nothing = "Check by checker · Small: it found nothing to report in what the turns \
                   changed (1 file); files here have changed since it began";
    let (drawn, next) = first_look(&|checkout| checkout.write("a.txt", "three\n"));
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             It says two now.\n\
             [checker · Small · review #1 · finished]\n\
             \x20 | CHECK: none\n\
             ({OUTSIDE}: changed a.txt)\n\
             ({nothing})\n\
             (Fake was sent N characters to catch it up)\n\
             heard\n"
        )
    );
    // The working agent is told both, the change first.
    let told = next.first().unwrap();
    let (changed, checked) = (told.find(OUTSIDE).unwrap(), told.find(nothing).unwrap());
    assert!(changed < checked, "{told}");

    // No snapshot can be taken when the first look ends: it is said once.
    let (drawn, _) = first_look(&|checkout| {
        let made = std::fs::File::create(checkout.work().join("large.bin")).unwrap();
        made.set_len((1 << 28) + 1).unwrap();
    });
    let unseen = format!(
        "\x20 | CHECK: none\n\
         (Check by checker · Small: it found nothing to report in what the turns changed \
         (1 file); no snapshot of the files could be taken to see whether they have changed \
         since it began: {LARGE})\n\
         (Fake was sent N characters to catch it up)\n\
         heard\n"
    );
    assert!(drawn.ends_with(&unseen), "{drawn}");
    assert_eq!(drawn.matches(LARGE).count(), 1, "{drawn}");

    // A file appears while the second look goes, and it settles its finding.
    let (drawn, _) = second_look(
        (
            "three",
            "FIXED 1: a.txt says three now\n",
            "SETTLED 1: it says three\nCHECK: settled\n",
        ),
        "it takes each as settled",
        &|checkout| checkout.write("b.txt", "new\n"),
    );
    let settled = format!(
        "\x20 | CHECK: settled\n\
         ({OUTSIDE}: added b.txt)\n\
         (Check by checker · Small: Fake fixed or answered its 1 finding, and it takes each \
         as settled; files here have changed since its second look began)\n"
    );
    assert!(drawn.ends_with(&settled), "{drawn}");

    // The file in dispute is changed while the second look goes: its lines
    // are shown as the checker saw them, and are not said to be as it is now.
    let (drawn, hints) = second_look(
        (
            "2",
            "FIXED 1: it says 2 now\n",
            "DISPUTED 1: 2 is not three\nCHECK: disputed\n",
        ),
        "still disputed after Fake's answer",
        &|checkout| checkout.write("a.txt", "three\n"),
    );
    let disputed = format!(
        "\x20 | CHECK: disputed\n\
         ({OUTSIDE}: changed a.txt)\n\
         (Check by checker · Small: 1 of its 1 finding still disputed after Fake's answer; \
         files here have changed since its second look began)\n"
    );
    assert!(drawn.ends_with(&disputed), "{drawn}");
    let set_out = "Finding 1, as checker · Small put it:\n\
                   \x20 | a.txt:1: says two, and the developer asked for three (sure)\n\
                   a.txt, around line 1, as checker · Small last saw it:\n\
                   \x20 |    1  2\n\
                   Fake said it fixed that:\n\
                   \x20 | it says 2 now\n\
                   checker · Small then said:\n\
                   \x20 | 2 is not three\n\
                   (yours to settle: your next message goes to Fake, with what checker · Small \
                   last said)\n";
    assert!(hints.ends_with(set_out), "{hints}");
}

// A reopened chat starts no check again. One that ran to its end is told as
// it went; one cut off in the working agent's turn is told as far as it
// got, and nothing is said of how it would have ended.
#[test]
fn a_reopened_chat_tells_a_check_as_far_as_it_went_and_starts_none() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    let (held, _, _, _) = chat_checking(
        &checkout,
        fixes(
            "FIXED 1: a.txt says three now\n",
            vec![Step::UntilInputCloses],
        ),
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&got("first"), FOUND), settles(&got("second"))],
            drawn: vec![then(SETTLED, || vec![Event::InputClosed])],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    let mut writer = opening();
    writer.extend([
        keeping(&got("next")),
        chunk("heard"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line("/runs"), line("next")],
        Checking {
            looks: Vec::new(),
            drawn: vec![then("heard\n", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    let sent = "Fake was sent what checker · Small found in its check, to fix or answer";
    let first = "Review question: check of what the turns changed\n\
                 finished\n\
                 FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n\
                 CHECK: findings\n";
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             (reopened: 7 turns before this; the last 6 follow)\n\
             [Fake]\n\
             It says two now.\n\
             [checker · Small · review #1]\n\
             {first}\
             ({sent})\n\
             [Fake]\n\
             FIXED 1: a.txt says three now\n\
             [checker · Small · review #2]\n\
             Review question: check, second look\n\
             finished\n\
             SETTLED 1: it says three\n\
             CHECK: settled\n\
             {SETTLED}\
             (the agent has not seen these: they go with your next message, shown first)\n\
             (Fake was sent N characters to catch it up)\n\
             heard\n"
        )
    );
    assert!(
        hints.starts_with(
            "Writer · Fake · idle  \n\
             #1 · checker · Small · finished  check of what the turns changed\n\
             #2 · checker · Small · finished  check, second look\n\
             Before your message, Fake would be sent this to catch it up:\n"
        ),
        "{hints}"
    );
    let caught_up = &kept(&got("next"))[0];
    assert!(
        caught_up.contains(&format!(
            "\nWhat happened since you last spoke, in order:\n\
             - The developer, to Fake: make a.txt say three\n\
             - Fake answered, beginning: It says two now.\n\
             - checker · Small · review #1 answered, beginning: {first}\
             - {sent}\n\
             - Fake answered, beginning: FIXED 1: a.txt says three now\n\
             - checker · Small · review #2 answered, in full:\n\
             Review question: check, second look\n\
             finished\n\
             SETTLED 1: it says three\n\
             CHECK: settled\n\
             - {}\n\n",
            told_of(SETTLED)
        )),
        "{caught_up}"
    );

    // Cut off in the working agent's turn on what was found.
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = wrote_two();
    writer.extend([
        expect(r#""text":"Check by checker · Small: fix or answer its "#),
        shell("printf 'three\\n' >a.txt"),
        chunk("Looking.\n"),
        Step::UntilInputCloses,
    ]);
    let (held, _, _, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&got("first"), FOUND)],
            drawn: vec![then("Looking.\n", || {
                vec![Event::Interrupt, Event::Interrupt, read_on()]
            })],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    let mut writer = opening();
    writer.extend([
        keeping(&got("next")),
        chunk("heard"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line("/runs"), line("/changes"), line("next")],
        Checking {
            looks: Vec::new(),
            drawn: vec![then("heard\n", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    let cut_off = "Fake's turn (\"Check by checker · Small: fix or answer its 1 finding\") never \
                   finished; since it began, by it or outside it";
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             (reopened: 4 turns before this; the last 4 follow)\n\
             > make a.txt say three (to Fake)\n\
             [Fake]\n\
             It says two now.\n\
             [checker · Small · review #1]\n\
             {first}\
             ({sent})\n\
             (the agent has not seen these: they go with your next message, shown first)\n\
             ({cut_off}: changed a.txt)\n\
             (Fake was sent N characters to catch it up)\n\
             heard\n"
        )
    );
    assert!(
        hints.starts_with(&format!(
            "Writer · Fake · idle  \n\
             #1 · checker · Small · finished  check of what the turns changed\n\
             {cut_off}, 1 file changed:\n\
             \x20 changed  a.txt  +1 -1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             Before your message, Fake would be sent this to catch it up:\n"
        )),
        "{hints}"
    );
    // Nothing says how the check would have ended.
    assert!(!format!("{drawn}{hints}").contains("Check by checker · Small not"));
    let caught_up = &kept(&got("next"))[0];
    assert!(
        caught_up.contains(&format!(
            "- checker · Small · review #1 answered, in full:\n\
             {first}\
             - {sent}\n\
             - {cut_off}: changed a.txt\n\n"
        )),
        "{caught_up}"
    );
}

// A change too long to tell whole is told as far as its limit goes, in
// whole lines, and the checker is told that the rest is in the files.
#[test]
fn a_change_too_long_to_tell_whole_is_cut_at_a_line_and_said_to_be() {
    let checkout = says_one();
    let mut writer = opening();
    writer.extend([
        prompt(ASKED),
        shell(
            "i=0; while [ $i -lt 500 ]; do printf 'line %s of a long file, the same again\\n' \
             $i; i=$((i+1)); done >long.txt",
        ),
        chunk("Written."),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                then("(check declined)\n", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| "no",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    let (_, change) = hints.split_once("  |   added    long.txt  +500\n").unwrap();
    let (patch, rest) = change
        .split_once("  | (how the rest changed is not told here: read the files)\n")
        .unwrap();
    assert!(
        rest.starts_with("  | \n  | Check that change against"),
        "{rest}"
    );
    // Each line is shown after four characters: at most one line is short of the limit.
    let told: usize = patch.lines().map(|line| line.len() - 4 + 1).sum();
    assert!((11_958..=12_000).contains(&told), "{told}");
    let last = patch.lines().last().unwrap();
    assert!(last.ends_with(" of a long file, the same again"), "{last}");
}

// ---- A check held outside any chat: `telmoni check`.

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

/// Where what is printed goes when its reader has gone, or cannot take it.
struct Unwritable(std::io::ErrorKind);

impl Write for Unwritable {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(self.0.into())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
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
const OUTSIDE_ASK: &str = "\nNothing says what the change is for but the change itself. Report \
    what is wrong in it: a mistake, something left half done, something it breaks. Leave out \
    style, and what you would only have done differently.\n\n\
    Say first what you needed to run and could not, if anything: a test, say. Then end your \
    answer in this form, with nothing after it:\n\
    FINDING <number>: <file>:<line>: <what is wrong, and why> (<sure, likely or unsure>)\n\
    CHECK: <findings or none>\n\
    Give one FINDING line for each thing you report, numbered from 1. End with `CHECK: \
    findings`, or with `CHECK: none` when you report nothing.\n";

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

// Outside a chat, a check sends an agent what the working files hold
// against the last commit, as the person was shown it, and prints what the
// agent answered, the lines each finding names, and one line that says how
// it ended. The person's repository is left as it was.
#[test]
fn a_check_outside_a_chat_prints_what_the_checker_found() {
    let checkout = says_two_uncommitted();
    let sent = checkout.0.join("sent");
    let before = checkout.state();
    let new_file = if cfg!(target_os = "linux") {
        "/tmp/telmoni-review-7-0/tree/new.txt"
    } else {
        "new.txt"
    };
    let said = format!(
        "I could not run the tests.\n\
                FINDING 1: a.txt:1: says two (sure)\n\
                FINDING 2: `{new_file}:1`: nothing reads it (unsure)\n\
                FINDING 3: the change has no test (likely)\n\
                CHECK: findings\n"
    );
    let (ended, printed, hints, started) =
        check_outside(&checkout, Outside::answering(look(&sent, &said), "yes"));
    assert_eq!(ended.unwrap(), check::Outcome::Findings);
    assert_eq!(check::Outcome::Findings.status(), 3);
    assert_eq!(started, 1);
    let brief = format!(
        "{OUTSIDE_HEAD}\nThe change to check: what the working files hold now against the \
         last commit.\n\
         \x20 changed  a.txt  +1 -1\n\
         \x20 added    new.txt  +1\n\
         diff --git a/a.txt b/a.txt\n\
         index 5626abf..f719efd 100644\n\
         --- a/a.txt\n\
         +++ b/a.txt\n\
         @@ -1 +1 @@\n\
         -one\n\
         +two\n\
         diff --git a/new.txt b/new.txt\n\
         new file mode 100644\n\
         index 0000000..3e75765\n\
         --- /dev/null\n\
         +++ b/new.txt\n\
         @@ -0,0 +1 @@\n\
         +new\n\
         {OUTSIDE_ASK}"
    );
    assert_eq!(kept(&sent), std::slice::from_ref(&brief));
    assert_eq!(
        hints,
        format!(
            "{}(check · checker · starting)\n(check · checker · Small · working)\n",
            preview_outside(&brief)
        )
    );
    assert_eq!(
        printed,
        format!(
            "[checker · Small · check · finished]\n\
         \x20 | I could not run the tests.\n\
         \x20 | FINDING 1: a.txt:1: says two (sure)\n\
         \x20 | FINDING 2: `{new_file}:1`: nothing reads it (unsure)\n\
         \x20 | FINDING 3: the change has no test (likely)\n\
         \x20 | CHECK: findings\n\
         Finding 1: a.txt, around line 1, as the checker read it:\n\
         \x20 |    1  two\n\
         Finding 2: {new_file}, around line 1, as the checker read it:\n\
         \x20 |    1  new\n\
         Check by checker · Small: 3 findings in what differs from the last commit (2 files)\n"
        )
    );
    assert!(!format!("{printed}{hints}").contains("synthetic-value"));
    assert_eq!(checkout.state(), before);
}

// A checker that reports nothing is said to have found nothing, and the
// command ends as it does when nothing differs.
#[test]
fn a_check_outside_a_chat_that_finds_nothing_says_so() {
    let checkout = says_two_uncommitted();
    let sent = checkout.0.join("sent");
    let (ended, printed, _, _) = check_outside(
        &checkout,
        Outside::answering(look(&sent, "All of it holds.\nCHECK: none\n"), "y"),
    );
    assert_eq!(ended.unwrap(), check::Outcome::Clean);
    assert_eq!(check::Outcome::Clean.status(), 0);
    assert_eq!(
        printed,
        "[checker · Small · check · finished]\n\
         \x20 | All of it holds.\n\
         \x20 | CHECK: none\n\
         Check by checker · Small: it found nothing to report in what differs from the last \
         commit (2 files)\n"
    );
}

// ⚠ A check that did not run to a verdict is never said to have found
// nothing: an answer in no form this command reads, a checker that goes
// before it ends, and a turn that ends another way.
#[test]
fn a_check_outside_a_chat_without_a_verdict_is_not_checked() {
    let mut gone = opening_offering(offering("small", &[("small", "Small")]));
    gone.extend([
        shell("IFS= read -r line || exit 7"),
        chunk("CHECK: none\n"),
        Step::Exit(3),
    ]);
    let mut refused = opening_offering(offering("small", &[("small", "Small")]));
    refused.extend([
        shell("IFS= read -r line || exit 7"),
        chunk("CHECK: none\n"),
        done(3, "refusal"),
        Step::UntilInputCloses,
    ]);
    let cases = [
        (
            look(&PathBuf::from("/dev/null"), "Looks good to me.\n"),
            "[checker · Small · check · finished]\n\
             \x20 | Looks good to me.\n\
             Check by checker · Small: the change was not checked: its answer gave no verdict \
             this command can read\n",
        ),
        (
            gone,
            "[checker · Small · check · failed (reviewer disconnected)]\n\
             \x20 | CHECK: none\n\
             Check by checker · Small: the change was not checked: its review ended as: failed \
             (reviewer disconnected)\n",
        ),
        (
            refused,
            "[checker · Small · check · refusal]\n\
             \x20 | CHECK: none\n\
             Check by checker · Small: the change was not checked: its review ended as: \
             refusal\n",
        ),
    ];
    for (checker, said) in cases {
        let checkout = says_two_uncommitted();
        let (ended, printed, _, _) = check_outside(&checkout, Outside::answering(checker, "yes"));
        assert_eq!(ended.unwrap(), check::Outcome::NotChecked, "{said}");
        assert_eq!(printed, said);
    }
    assert_eq!(check::Outcome::NotChecked.status(), 5);
}

// A checker that cannot start leaves the change said to be not checked,
// with why it did not start.
#[test]
fn a_check_outside_a_chat_whose_checker_cannot_start_is_not_checked() {
    let checkout = says_two_uncommitted();
    let with = Outside {
        checker: None,
        ..Outside::answering(Vec::new(), "yes")
    };
    let (ended, printed, hints, started) = check_outside(&checkout, with);
    assert_eq!(ended.unwrap(), check::Outcome::NotChecked);
    assert_eq!(started, 1);
    let (first, last) = printed.trim_end().split_once('\n').unwrap();
    assert!(first.starts_with("[checker · check · failed ("), "{first}");
    assert!(
        last.starts_with(
            "Check by checker: the change was not checked: its review ended as: failed ("
        ),
        "{last}"
    );
    assert!(!last.contains('\n'), "{last}");
    assert!(hints.ends_with("(check · checker · starting)\n"), "{hints}");
}

// Nothing is sent without a yes from a person who could read what would
// be: a no, an answer that is neither, input that ends, a key that stops,
// and no terminal at all each start no checker.
#[test]
fn a_check_outside_a_chat_starts_nothing_without_a_yes() {
    let declined = "(check declined: nothing was sent)\n";
    let cases: [(Vec<Event>, bool, &str); 5] = [
        (vec![line("no")], true, declined),
        (
            vec![line("maybe"), line("N")],
            true,
            "(answer yes or no)\n(check declined: nothing was sent)\n",
        ),
        (vec![Event::InputClosed], true, declined),
        (vec![Event::Interrupt], true, declined),
        (
            vec![line("yes")],
            false,
            "(not checked: a check starts on a yes at a terminal, where what the agent would \
             be sent is shown first)\n",
        ),
    ];
    for (typed, at_terminal, said) in cases {
        let checkout = says_two_uncommitted();
        let with = Outside {
            checker: None,
            typed,
            beside: Vec::new(),
            before_end: Vec::new(),
            at_terminal,
            settle: Duration::ZERO,
        };
        let (ended, printed, hints, started) = check_outside(&checkout, with);
        assert_eq!(ended.unwrap(), check::Outcome::NotChecked, "{said}");
        assert_eq!(started, 0, "{said}");
        assert_eq!(printed, "", "{said}");
        assert!(hints.ends_with(said), "{hints}");
        // What would be sent is shown to a person, and to nobody else.
        assert_eq!(hints.contains("Check with checker"), at_terminal);
    }
}

// A line typed before the question could be read does not answer it.
#[test]
fn a_check_outside_a_chat_is_not_started_by_a_line_typed_ahead() {
    let checkout = says_two_uncommitted();
    let too_soon = "(typed before the question could be read: answer it again)\n";
    let with = Outside {
        checker: None,
        typed: vec![line("yes")],
        beside: vec![then(too_soon, || vec![Event::InputClosed])],
        before_end: Vec::new(),
        at_terminal: true,
        settle: Duration::from_secs(3600),
    };
    let (ended, _, hints, started) = check_outside(&checkout, with);
    assert_eq!(ended.unwrap(), check::Outcome::NotChecked);
    assert_eq!(started, 0);
    assert!(
        hints.ends_with(&format!("{too_soon}(check declined: nothing was sent)\n")),
        "{hints}"
    );
}

// The checker reads the files as they are when it starts: a file changed
// after the person was shown what would be sent starts no checker.
#[test]
fn a_check_outside_a_chat_does_not_start_on_files_that_changed_since_shown() {
    let checkout = says_two_uncommitted();
    let with = Outside {
        checker: None,
        typed: Vec::new(),
        beside: vec![then("? Start this check?", || {
            checkout.write("a.txt", "three\n");
            vec![line("yes")]
        })],
        before_end: Vec::new(),
        at_terminal: true,
        settle: Duration::ZERO,
    };
    let (ended, printed, hints, started) = check_outside(&checkout, with);
    assert_eq!(ended.unwrap(), check::Outcome::NotChecked);
    assert_eq!((started, printed.as_str()), (0, ""));
    assert!(
        hints.ends_with(
            "(the check did not start: the files changed after you were shown what would be \
             sent; telmoni check shows them as they are now)\n"
        ),
        "{hints}"
    );
}

// With nothing to check the person is asked nothing, at a terminal or not;
// and a folder in no Git working tree is an error that says so.
#[test]
fn a_check_outside_a_chat_with_nothing_to_check_asks_nothing() {
    let unchanged = says_one();
    unchanged.git(&["add", "."]);
    unchanged.git(&["commit", "--quiet", "-m", "first"]);
    // What no snapshot covers is no change either.
    unchanged.write(".env", "KEY=synthetic-value\n");
    for at_terminal in [true, false] {
        let with = Outside {
            checker: None,
            // Read by nothing: a check that asked would take it for a no.
            typed: vec![Event::InputClosed],
            beside: Vec::new(),
            before_end: Vec::new(),
            at_terminal,
            settle: Duration::ZERO,
        };
        let (ended, printed, hints, started) = check_outside(&unchanged, with);
        assert_eq!(ended.unwrap(), check::Outcome::Clean);
        assert_eq!(
            printed,
            "Nothing to check: the files here are as the last commit has them\n"
        );
        assert_eq!((started, hints.as_str()), (0, ""));
    }

    let plain = Checkout::plain();
    plain.write("a.txt", "one\n");
    let with = Outside::answering(Vec::new(), "yes");
    let (ended, printed, hints, started) = check_outside(&plain, with);
    assert_eq!(
        ended.unwrap_err().to_string(),
        "the files here could not be read for a check: this folder is not in a Git working tree"
    );
    assert_eq!((started, printed.as_str(), hints.as_str()), (0, "", ""));
}

// A key that stops ends the checker's look, and a look that was stopped is
// not gone on with, though it had just answered: once while the checker is
// at work, twice without waiting for its end, and once as it ends.
#[test]
fn a_check_outside_a_chat_that_is_stopped_is_not_checked() {
    let working = "(check · checker · Small · working)\n";
    let at_work = || {
        let mut steps = opening_offering(offering("small", &[("small", "Small")]));
        steps.extend([shell("IFS= read -r line || exit 7"), Step::UntilInputCloses]);
        steps
    };
    let stopped = "[checker · Small · check · stopped]\n\
                   Check by checker · Small: the change was not checked: its review was \
                   stopped\n";
    for presses in [1, 2] {
        let checkout = says_two_uncommitted();
        let with = Outside {
            beside: vec![then(working, move || {
                (0..presses).map(|_| Event::Interrupt).collect()
            })],
            ..Outside::answering(at_work(), "yes")
        };
        let (ended, printed, hints, _) = check_outside(&checkout, with);
        assert_eq!(ended.unwrap(), check::Outcome::NotChecked);
        assert_eq!(printed, stopped);
        assert!(hints.ends_with("(stopping the check)\n"), "{hints}");
    }

    let checkout = says_two_uncommitted();
    let with = Outside {
        before_end: vec![Event::Interrupt],
        ..Outside::answering(look(&checkout.0.join("sent"), "CHECK: none\n"), "yes")
    };
    let (ended, printed, _, _) = check_outside(&checkout, with);
    assert_eq!(ended.unwrap(), check::Outcome::NotChecked);
    assert!(
        printed.ends_with(
            "Check by checker · Small: the change was not checked: its review was stopped\n"
        ),
        "{printed}"
    );
    assert!(!printed.contains("found nothing"), "{printed}");
}

// A finding's lines are read from the files as the checker was sent them,
// inside the folder: a place outside it, a file no snapshot covers and a
// line no file has show none, and the places of the first twenty are shown.
#[test]
fn a_check_outside_a_chat_shows_only_lines_of_the_files_it_covers() {
    let checkout = says_two_uncommitted();
    let mut said = String::from(
        "FINDING 1: .env:1: holds a key (sure)\n\
         FINDING 2: ../home/.gitconfig:1: outside (sure)\n\
         FINDING 3: /etc/hostname:1: outside (sure)\n\
         FINDING 4: a.txt:9: no such line (sure)\n\
         FINDING 5: kept.txt:1: unchanged, and read all the same (sure)\n",
    );
    for number in 6..=22 {
        said.push_str(&format!("FINDING {number}: a.txt:1: again (sure)\n"));
    }
    said.push_str("CHECK: findings\n");
    std::fs::write(checkout.0.join("home").join(".gitconfig"), "[user]\n").unwrap();
    let sent = checkout.0.join("sent");
    let (ended, printed, _, _) =
        check_outside(&checkout, Outside::answering(look(&sent, &said), "yes"));
    assert_eq!(ended.unwrap(), check::Outcome::Findings);
    let (_, places) = printed.split_once("  | CHECK: findings\n").unwrap();
    let mut shown = String::from(
        "Finding 5: kept.txt, around line 1, as the checker read it:\n  |    1  kept\n",
    );
    for number in 6..=20 {
        shown.push_str(&format!(
            "Finding {number}: a.txt, around line 1, as the checker read it:\n  |    1  two\n"
        ));
    }
    shown.push_str(
        "(the places of its first 20 findings are shown, and no more)\n\
         Check by checker · Small: 22 findings in what differs from the last commit (2 files)\n",
    );
    assert_eq!(places, shown);
    assert!(!printed.contains("synthetic-value"), "{printed}");
}

// A reader that has gone, as `head` does, is no failure: how the check
// ended is still what the command ends with. Output that cannot be
// written for another reason is an error, since a script would read it.
#[test]
fn a_check_outside_a_chat_ends_as_it_went_though_its_reader_has_gone() {
    let said = "FINDING 1: a.txt:1: says two (sure)\nCHECK: findings\n";
    let checkout = says_two_uncommitted();
    let with = Outside::answering(look(&checkout.0.join("sent"), said), "yes");
    let mut gone = Unwritable(std::io::ErrorKind::BrokenPipe);
    let (ended, _, started) = check_outside_to(&checkout, with, &mut gone);
    assert_eq!(ended.unwrap(), check::Outcome::Findings);
    assert_eq!(started, 1);

    let checkout = says_two_uncommitted();
    let with = Outside::answering(look(&checkout.0.join("sent"), said), "yes");
    let mut full = Unwritable(std::io::ErrorKind::StorageFull);
    let (ended, _, _) = check_outside_to(&checkout, with, &mut full);
    let why = ended.unwrap_err();
    assert!(
        why.to_string().starts_with("writing the output failed: "),
        "{why}"
    );
    let why = why.downcast_ref::<std::io::Error>().unwrap();
    assert_eq!(why.kind(), std::io::ErrorKind::StorageFull);
}

// What the checker found is of the files as they were when it began: a
// file changed while it looked is said beside the verdict.
#[test]
fn a_check_outside_a_chat_says_when_the_files_changed_while_the_checker_looked() {
    let checkout = says_two_uncommitted();
    let mut checker = opening_offering(offering("small", &[("small", "Small")]));
    checker.extend([
        shell("IFS= read -r line || exit 7"),
        shell("printf 'three\\n' >a.txt"),
        chunk("CHECK: none\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (ended, printed, _, _) = check_outside(&checkout, Outside::answering(checker, "yes"));
    assert_eq!(ended.unwrap(), check::Outcome::Clean);
    assert!(
        printed.ends_with(
            "Check by checker · Small: it found nothing to report in what differs from the \
             last commit (2 files); files here have changed since it began\n"
        ),
        "{printed}"
    );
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
                let agent = Agent::start(&command, &[], &folder, None, sink)?;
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

/// Git in `folder` with nobody's settings: whether it succeeded, and what
/// it printed.
fn git_in(folder: &std::path::Path, args: &[&str]) -> (bool, String) {
    let done = std::process::Command::new("/usr/bin/git")
        .args(args)
        .current_dir(folder)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    let printed = String::from_utf8_lossy(&done.stdout);
    (done.status.success(), printed.trim_end().to_owned())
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

// A run starts on a yes and works in a copy of the repository of its own,
// which begins as the folder is, with what no commit holds yet. Its turn is
// drawn whole once it ends, with what it changed there; and no file of the
// developer's has changed, nor anything of their Git.
#[test]
fn a_run_works_in_a_copy_of_its_own_and_its_turn_is_drawn_whole() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("gone.txt", "going\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    checkout.write("a.txt", "one\ntwo\n");
    checkout.write("new.txt", "new\n");
    let before = checkout.state();
    let files = |checkout: &Checkout| {
        ["a.txt", "new.txt", "made.txt", "gone.txt"].map(|path| checkout.read(path))
    };
    let untouched = files(&checkout);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("add a third line"),
        // Its copy begins as the folder is, with what no commit holds yet.
        shell(r#"test "$(/bin/cat a.txt)" = "$(printf 'one\ntwo')" || exit 21"#),
        shell(r#"test "$(/bin/cat new.txt)" = new || exit 22"#),
        chunk("adding it\n"),
        update(
            "tool_call",
            json!({ "toolCallId": "t1", "title": "Edit a.txt", "kind": "edit",
                "status": "completed", "content": [{ "type": "diff", "path": "a.txt",
                    "oldText": "one\ntwo\n", "newText": "one\ntwo\nthree\n" }] }),
        ),
        shell("printf 'one\\ntwo\\nthree\\n' >a.txt"),
        shell("printf 'made\\n' >made.txt"),
        shell("/bin/rm gone.txt"),
        chunk("done"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = add a third line")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![then("(run #1 changed 3 files in its copy", || {
                // What it did is in its copy, and nowhere of the developer's.
                assert_eq!(files(&checkout), untouched);
                assert_eq!(checkout.state(), before);
                vec![line("/runs")]
            })],
            beside: vec![
                typing(
                    "#1 · run · Runner · finished  add a third line\n",
                    "/diff 1",
                ),
                typing("/diff 1 <file> shows how one changed", "/diff 1 a.txt"),
                typing("  + three\n", "/diff 1 new.txt"),
                typing("did not change", "/quit"),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | adding it\n\
         \x20 | · Edit a.txt\n\
         \x20 | ± a.txt\n\
         \x20 |   + three\n\
         \x20 | done\n\
         (run #1 changed 3 files in its copy: changed a.txt, deleted gone.txt, added made.txt)\n"
    );
    assert_eq!(
        hints,
        format!(
            "Run by Runner\n\
             {REACH}\n\
             Task:\n\
             \x20 | add a third line\n\
             Start this run?\n\
             (run #1 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · working)\n\
             (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes the \
             copy; /run 1 = <message> sends it back to work)\n\
             Writer · Fake · idle  \n\
             #1 · run · Runner · finished  add a third line\n\
             Runner's run #1 (\"add a third line\") changed 3 files in its copy:\n\
             \x20 changed  a.txt  +1 -0\n\
             \x20 deleted  gone.txt  -1\n\
             \x20 added    made.txt  +1\n\
             /diff 1 <file> shows how one changed; /keep 1 puts them here, asking first.\n\
             In the copy of Runner's run #1 (\"add a third line\"):\n\
             ± a.txt\n\
             \x20 + three\n\
             (`new.txt` did not change in Runner's run #1 (\"add a third line\"))\n"
        )
    );
    assert_eq!(files(&checkout), untouched);
    assert_eq!(checkout.state(), before);

    // Its copy is beside the chat's record: the repository whole, on a
    // branch of the run's own at the developer's commit, with no way back
    // to where it was copied from, and its files as its agent left them.
    let tree = checkout.0.join("chats").join("one.runs").join("1");
    let tree = tree.join("tree");
    let git = |args: &[&str]| git_in(&tree, args);
    assert_eq!(
        git(&["symbolic-ref", "--short", "HEAD"]),
        (true, "telmoni/run-1".to_owned())
    );
    assert_eq!(
        git(&["rev-parse", "HEAD"]).1,
        checkout.git(&["rev-parse", "HEAD"]).trim_end()
    );
    assert_eq!(git(&["log", "--format=%s"]), (true, "first".to_owned()));
    assert_eq!(
        git(&["config", "--get", "remote.origin.url"]),
        (false, String::new())
    );
    assert_eq!(
        git(&["config", "--get", "user.email"]),
        (true, "run@telmoni.invalid".to_owned())
    );
    let there = |path: &str| std::fs::read_to_string(tree.join(path)).ok();
    assert_eq!(there("a.txt").as_deref(), Some("one\ntwo\nthree\n"));
    assert_eq!(there("new.txt").as_deref(), Some("new\n"));
    assert_eq!(there("made.txt").as_deref(), Some("made\n"));
    assert_eq!(there("gone.txt"), None);

    // The record holds its start, who it was by, and its turn whole with
    // what it changed: the snapshots it began as and ended as.
    let rows = rows_of_runs(&record);
    let id = |row: &serde_json::Value, key: &str| {
        let id = row[key].as_str().unwrap().to_owned();
        assert!(
            id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()),
            "{id}"
        );
        id
    };
    let (base, result) = (id(&rows[0], "runBase"), id(&rows[1], "runResult"));
    assert_ne!(base, result);
    assert_eq!(
        rows,
        [
            json!({ "run": 1, "runAgent": "runner", "runSigned": "Runner",
                "runTask": "add a third line", "runBase": base }),
            json!({ "run": 1, "runEnd": "finished", "runBy": "runner",
                "signed": "Runner · run #1", "runResult": result,
                "text": "Run task: add a third line\nfinished\nadding it\ndone\nIn its own \
                    copy of the repository it changed 3 files: changed a.txt, deleted \
                    gone.txt, added made.txt. None of that is in the developer's folder \
                    unless they keep it." }),
        ]
    );
}

// Keeping a run's work puts it in the developer's files only on a yes,
// merged with what they changed since it began. `/undo` takes it back and
// `/redo` puts it there again, and the writer is told with its next
// message; nothing of the developer's Git changes.
#[test]
fn a_runs_work_is_kept_on_a_yes_merged_with_what_changed_since() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("b.txt", "b\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let before = checkout.state();
    let got = checkout.0.join("next");
    let files =
        |checkout: &Checkout| ["a.txt", "b.txt", "made.txt"].map(|path| checkout.read(path));
    let held_as = |a: &str, made: Option<&str>| {
        [
            Some(a.to_owned()),
            Some("b\nmine\n".to_owned()),
            made.map(str::to_owned),
        ]
    };

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("add two"),
        shell("printf 'one\\ntwo\\n' >a.txt"),
        shell("printf 'made\\n' >made.txt"),
        chunk("added"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.extend([
        keeping(&got),
        chunk("noted"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    // Yes to the run, no to keeping it, then yes to keeping it, to the
    // undo and to the redo.
    let mut answers = ["yes", "no", "yes", "yes", "yes"].into_iter();
    let mut answer = |asked: &str| (asked == "yes or no? ").then(|| answers.next().unwrap());
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = add two")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                then("(run #1 changed 2 files in its copy", || {
                    // The developer goes on in their own files meanwhile.
                    checkout.write("b.txt", "b\nmine\n");
                    vec![line("/keep 1")]
                }),
                then("(nothing was kept: every file is as it was)", || {
                    assert_eq!(files(&checkout), held_as("one\n", None));
                    vec![line("/keep 1")]
                }),
                then("noted", || vec![Event::InputClosed]),
            ],
            beside: vec![
                then("(/undo takes that back", || {
                    assert_eq!(files(&checkout), held_as("one\ntwo\n", Some("made\n")));
                    vec![line("/changes")]
                }),
                typing("/undo puts", "/undo"),
                then("(/redo takes that back", || {
                    assert_eq!(files(&checkout), held_as("one\n", None));
                    vec![line("/redo")]
                }),
                then(
                    "(each agent is told when it is next sent a message)",
                    || {
                        assert_eq!(files(&checkout), held_as("one\ntwo\n", Some("made\n")));
                        vec![line("/runs")]
                    },
                ),
                typing("finished, kept  add two\n", "next"),
            ],
            answer: &mut answer,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(files(&checkout), held_as("one\ntwo\n", Some("made\n")));
    // Their commit, their branches and what they have staged are as they were.
    assert_eq!(checkout.state()[1..], before[1..]);
    const KEPT: &str = "The developer kept the work of Runner's run #1 (\"add two\") in the \
        files here, changing 2 files: a.txt, made.txt";
    const UNDONE: &str = "The developer undid Runner's run #1 (\"add two\") in the files, \
        putting 2 files back as before it: a.txt, made.txt";
    const REDONE: &str = "The developer took back the undo of Runner's run #1 (\"add two\"), \
        leaving 2 files as before that undo: a.txt, made.txt";
    let (told, end) = drawn.split_once("(Fake was sent ").unwrap();
    assert_eq!(
        told,
        format!(
            "Fake 1.0\n\
             [Runner · run #1 · finished]\n\
             \x20 | added\n\
             (run #1 changed 2 files in its copy: changed a.txt, added made.txt)\n\
             (Files here changed outside any agent's turn, by the developer or a program of \
             theirs: changed b.txt)\n\
             (nothing was kept: every file is as it was)\n\
             ({KEPT})\n({UNDONE})\n({REDONE})\n"
        )
    );
    assert!(
        end.ends_with(" characters to catch it up)\nnoted\n"),
        "{end}"
    );
    let preview = "To keep what Runner's run #1 (\"add two\") changed:\n\
        \x20 a.txt  is changed (+1 -0)\n\
        \x20 made.txt  is added (+1)\n\
        The files here have changed since it began: its changes are merged with them.\n\
        ? Keep these 2 files? yes changes them here; no leaves every file as it is\n";
    assert_eq!(
        hints.split_once("Start this run?\n").unwrap().1,
        format!(
            "(run #1 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · working)\n\
             (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes the \
             copy; /run 1 = <message> sends it back to work)\n\
             {preview}{preview}\
             (/undo takes that back; each agent is told when it is next sent a message)\n\
             Keeping Runner's run #1 (\"add two\") changed 2 files:\n\
             \x20 changed  a.txt  +1 -0\n\
             \x20 added    made.txt  +1\n\
             /changes <file> shows how one changed; /undo puts those files back.\n\
             To put back what Runner's run #1 (\"add two\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             \x20 made.txt  is deleted\n\
             ? Put these 2 files back? yes does; no leaves every file as it is\n\
             (/redo takes that back; each agent is told when it is next sent a message)\n\
             To take back the undo of Runner's run #1 (\"add two\"):\n\
             \x20 a.txt  goes back to how it was\n\
             \x20 made.txt  comes back\n\
             ? Take that back in these 2 files? yes does; no leaves every file as it is\n\
             (each agent is told when it is next sent a message)\n\
             Writer · Fake · idle  \n\
             #1 · run · Runner · finished, kept  add two\n"
        )
    );
    // The writer is told what it missed, in order, with the message.
    let sent = kept(&got);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(
        sent[0].contains(&format!(
            "- Runner · run #1 answered, in full:\nRun task: add two\nfinished\nadded\nIn its \
             own copy of the repository it changed 2 files: changed a.txt, added made.txt. None \
             of that is in the developer's folder unless they keep it.\n\
             - Files here changed outside any agent's turn, by the developer or a program of \
             theirs: changed b.txt\n\
             - {KEPT}\n- {UNDONE}\n- {REDONE}\n"
        )),
        "{}",
        sent[0]
    );
    assert_eq!(sent[1], "next");
    // The keeping is on record with the files either side of it: as they
    // were shown, with the developer's own change, and as it left them.
    let rows = lines_of_record(&record);
    let outside = rows.iter().find(|row| {
        row["told"]
            .as_str()
            .is_some_and(|told| told.starts_with("Files here changed"))
    });
    let was = outside.unwrap()["snapshot"].as_str().unwrap().to_owned();
    let keep = rows.iter().find(|row| row.get("keep").is_some()).unwrap();
    let after = keep["snapshot"].as_str().unwrap().to_owned();
    assert_ne!(was, after);
    assert_eq!(
        *keep,
        json!({ "keep": 1, "signed": "Runner", "asked": "add two", "was": was,
            "snapshot": after, "told": KEPT })
    );
}

// A run's work that does not go together with what the developer's files
// have become is shown with both sides, and nothing is changed. The run is
// sent back to work in the session it has, and is not kept while it works;
// once the files go together, keeping it asks as it always does.
#[test]
fn a_runs_work_that_conflicts_is_shown_and_changes_nothing() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let release = checkout.0.join("release");
    support::fifo(&release);
    let files = |checkout: &Checkout| ["a.txt", "b.txt"].map(|path| checkout.read(path));

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("say uno"),
        shell("printf 'uno\\n' >a.txt"),
        chunk("said"),
        done(3, "end_turn"),
        // Sent back, it is the session it was, with its files as it left them.
        prompt("and add b.txt"),
        shell(r#"test "$(/bin/cat a.txt)" = uno || exit 23"#),
        shell("printf 'bee\\n' >b.txt"),
        shell(&format!("read -r go <'{}'", release.display())),
        chunk("added"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = say uno")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                then("(run #1 changed 1 file in its copy", || {
                    checkout.write("a.txt", "eins\n");
                    vec![line("/keep 1")]
                }),
                then("(run #1 changed 2 files in its copy", || {
                    vec![line("/keep 1")]
                }),
                then("(The developer kept the work of", || {
                    vec![Event::InputClosed]
                }),
            ],
            beside: vec![
                then("Nothing was changed.", || {
                    assert_eq!(files(&checkout), [Some("eins\n".to_owned()), None]);
                    // The developer takes their own change back.
                    checkout.write("a.txt", "one\n");
                    vec![line("/run 1 = and add b.txt")]
                }),
                typing("(run #1 · Runner · sent back to work)", "/keep 1"),
                typing("(run #1 is still at work", "/diff 1"),
                then("/diff 1 <file> shows how one changed", || {
                    std::fs::write(&release, "go\n").unwrap();
                    Vec::new()
                }),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        files(&checkout),
        [Some("uno\n".to_owned()), Some("bee\n".to_owned())]
    );
    const OUTSIDE: &str = "Files here changed outside any agent's turn, by the developer or a \
        program of theirs: changed a.txt";
    const KEPT: &str = "The developer kept the work of Runner's run #1 (\"say uno\") in the \
        files here, changing 2 files: a.txt, b.txt";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             [Runner · run #1 · finished]\n\
             \x20 | said\n\
             (run #1 changed 1 file in its copy: changed a.txt)\n\
             ({OUTSIDE})\n\
             [Runner · run #1 · finished]\n\
             \x20 | added\n\
             (run #1 changed 2 files in its copy: changed a.txt, added b.txt)\n\
             ({OUTSIDE})\n\
             ({KEPT})\n"
        )
    );
    let commands = "(/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 \
        deletes the copy; /run 1 = <message> sends it back to work)\n";
    assert_eq!(
        hints.split_once("Start this run?\n").unwrap().1,
        format!(
            "(run #1 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · working)\n\
             {commands}\
             What Runner's run #1 (\"say uno\") changed does not go together with what the \
             files here have become since it began, in 1 file:\n\
             \x20 a.txt\n\
             \x20   <<<<<<< yours\n\
             \x20   eins\n\
             \x20   =======\n\
             \x20   uno\n\
             \x20   >>>>>>> run-1\n\
             Nothing was changed. `yours` is the files here; /diff 1 <file> shows the run's \
             side. Change the files here, or send it back with /run 1 = <message>, then /keep \
             1 again.\n\
             (run #1 · Runner · sent back to work)\n\
             (run #1 is still at work: wait for it, or /stop 1)\n\
             Runner's run #1 (\"say uno\") changed 1 file in its copy, as its last turn left \
             them:\n\
             \x20 changed  a.txt  +1 -1\n\
             /diff 1 <file> shows how one changed; /keep 1 puts them here, asking first.\n\
             {commands}\
             To keep what Runner's run #1 (\"say uno\") changed:\n\
             \x20 a.txt  is changed (+1 -1)\n\
             \x20 b.txt  is added (+1)\n\
             ? Keep these 2 files? yes changes them here; no leaves every file as it is\n\
             (/undo takes that back; each agent is told when it is next sent a message)\n"
        )
    );
    // The record has each turn of the run with its files then, the message
    // it was sent back with, and the keeping: from the files as they began.
    let rows = rows_of_runs(&record);
    let id = |row: usize, key: &str| rows[row][key].as_str().unwrap().to_owned();
    let (base, first, second) = (id(0, "runBase"), id(1, "runResult"), id(3, "runResult"));
    assert!(base != first && first != second && base != second);
    let ended = |result: &str, said: &str, changed: &str| {
        json!({ "run": 1, "runEnd": "finished", "runBy": "runner", "signed": "Runner · run #1",
            "runResult": result,
            "text": format!("Run task: say uno\nfinished\n{said}\nIn its own copy of the \
                repository it changed {changed}. None of that is in the developer's folder \
                unless they keep it.") })
    };
    assert_eq!(
        rows,
        [
            json!({ "run": 1, "runAgent": "runner", "runSigned": "Runner",
                "runTask": "say uno", "runBase": base }),
            ended(&first, "said", "1 file: changed a.txt"),
            json!({ "run": 1, "runSent": "and add b.txt", "told": "The developer sent run #1 \
                (Runner) back to work with: and add b.txt" }),
            ended(&second, "added", "2 files: changed a.txt, added b.txt"),
            json!({ "keep": 1, "signed": "Runner", "asked": "say uno", "was": base,
                "snapshot": second, "told": KEPT }),
        ]
    );
}

// A run started during a turn begins from the files as they were before
// that turn began. Its permission requests and the writer's are shown one
// at a time, the oldest first, and a line answers the one that is shown:
// never one still waiting behind it.
#[test]
fn a_runs_permission_requests_and_the_writers_are_answered_one_at_a_time() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let (release, after) = (checkout.0.join("release"), checkout.0.join("after"));
    support::fifo(&release);
    support::fifo(&after);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("build"),
        // What the writer's turn has done is not in its copy.
        shell("test ! -e w.txt || exit 24"),
        permission("r5", "make"),
        answered("r5", "selected", Some("allow")),
        chunk("built\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.extend([
        prompt("go"),
        shell("printf 'w\\n' >w.txt"),
        chunk("on it\n"),
        shell(&format!("read -r go <'{}'", release.display())),
        permission("p7", "rm x"),
        chunk("then\n"),
        answered("p7", "selected", Some("reject")),
        shell(&format!("read -r go <'{}'", after.display())),
        chunk("ok\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let go = |fifo: &std::path::Path| {
        std::fs::write(fifo, "go\n").unwrap();
        Vec::new()
    };
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("go")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                typing("on it\n", "/run runner = build"),
                // The writer's request came while the run's was shown.
                typing("then\n", "1"),
                then("(run #1 changed no file in its copy)\n", || go(&after)),
                then("ok\n", || vec![Event::InputClosed]),
            ],
            beside: vec![
                typing("? run #1 · Runner: make\n", "/runs"),
                then("#1 · run · Runner · needs permission  build\n", || {
                    go(&release)
                }),
                typing("? rm x\n", "3"),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    // The run's turn is drawn whole between the writer's lines, which then
    // go on under its name.
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         on it\n\
         then\n\
         [Runner · run #1 · finished]\n\
         \x20 | built\n\
         (run #1 changed no file in its copy)\n\
         [Writer · Fake]\n\
         ok\n"
    );
    let options = "  1) Allow   2) Always allow   3) Reject\n";
    assert_eq!(
        hints.split_once("Start this run?\n").unwrap().1,
        format!(
            "(run #1 · Runner · starting, from the files as they were before this turn began)\n\
             (run #1 · Runner · working)\n\
             ? run #1 · Runner: make\n\
             {options}\
             Writer · Fake · working  go\n\
             #1 · run · Runner · needs permission  build\n\
             ? rm x\n\
             {options}\
             (this turn changed 1 file; /changes shows it and /undo puts it back)\n"
        )
    );
    assert_eq!(checkout.read("w.txt").as_deref(), Some("w\n"));
    // It began from the snapshot taken before the writer's turn, and ended
    // with its files as they were.
    let rows = lines_of_record(&record);
    let asked = rows.iter().find(|row| row["by"] == "developer").unwrap();
    let before = asked["snapshot"].as_str().unwrap();
    assert_eq!(
        rows_of_runs(&record),
        [
            json!({ "run": 1, "runAgent": "runner", "runSigned": "Runner", "runTask": "build",
                "runBase": before }),
            json!({ "run": 1, "runEnd": "finished", "runBy": "runner",
                "signed": "Runner · run #1", "runResult": before,
                "text": "Run task: build\nfinished\nbuilt\nIt changed no file in its own copy \
                    of the repository." }),
        ]
    );
}

// `/stop` stops the run it names, which is drawn as it left its copy, and
// leaves the others at work: one whose turn has ended is sent back to work
// in the session it has. A run with no agent left is sent nothing.
#[test]
fn a_run_stopped_leaves_its_copy_and_the_others_at_work() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let spun = checkout.0.join("spun");
    support::fifo(&spun);

    let mut first = opening_as("Runner", json!(null));
    first.extend([
        prompt("spin"),
        shell("printf 'half\\n' >half.txt"),
        shell(&format!("printf 'x\\n' >'{}'", spun.display())),
        // It never ends its turn: only being stopped ends it.
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Runner", json!(null));
    second.extend([
        prompt("two"),
        chunk("did two\n"),
        done(3, "end_turn"),
        prompt("and more"),
        chunk("more\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = spin")],
        Running {
            runs: vec![first, second],
            models: &[],
            drawn: vec![
                typing("(run #2 changed no file in its copy)\n", "/stop 1"),
                then(
                    "(run #1 changed 1 file in its copy: added half.txt)\n",
                    || {
                        vec![
                            line("/stop 1"),
                            line("/run 1 = more"),
                            line("/run 2 = and more"),
                        ]
                    },
                ),
                // Its turn over, its agent can be stopped too.
                typing("  | more\n", "/stop 2"),
            ],
            beside: vec![
                then("(run #1 · Runner · working)\n", || {
                    // Its agent has begun on its copy before another is asked for.
                    assert_eq!(std::fs::read_to_string(&spun).unwrap(), "x\n");
                    vec![line("/run runner = two")]
                }),
                then("(run #2 has no agent now", || {
                    vec![line("/run 2 = again"), line("/runs"), Event::InputClosed]
                }),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(checkout.read("half.txt"), None);
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #2 · finished]\n\
         \x20 | did two\n\
         (run #2 changed no file in its copy)\n\
         [Runner · run #1 · stopped]\n\
         (run #1 changed 1 file in its copy: added half.txt)\n\
         [Runner · run #2 · finished]\n\
         \x20 | more\n\
         (run #2 changed no file in its copy)\n"
    );
    let asked = |task: &str, id: usize| {
        format!(
            "Run by Runner\n{REACH}\nTask:\n  | {task}\nStart this run?\n\
             (run #{id} · Runner · starting, from the files as they are now)\n\
             (run #{id} · Runner · working)\n"
        )
    };
    assert_eq!(
        hints,
        format!(
            "{}{}\
             (stopping run 1)\n\
             (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes the \
             copy)\n\
             (no active review or run with that number; /runs lists them)\n\
             (run #1 has no agent now: it cannot be sent a message)\n\
             (run #2 · Runner · sent back to work)\n\
             (stopping run 2)\n\
             (run #2 has no agent now: its copy stays until /discard 2)\n\
             (run #2 has no agent now: it cannot be sent a message)\n\
             Writer · Fake · idle  \n\
             #1 · run · Runner · stopped  spin\n\
             #2 · run · Runner · finished  two\n",
            asked("spin", 1),
            asked("two", 2),
        )
    );
    let rows = rows_of_runs(&record);
    let base = rows[0]["runBase"].as_str().unwrap().to_owned();
    let half = rows[3]["runResult"].as_str().unwrap().to_owned();
    assert_ne!(base, half);
    let start = |id: usize, task: &str| {
        json!({ "run": id, "runAgent": "runner", "runSigned": "Runner", "runTask": task,
            "runBase": base })
    };
    let ended = |said: &str| {
        json!({ "run": 2, "runEnd": "finished", "runBy": "runner", "signed": "Runner · run #2",
            "runResult": base, "text": format!("Run task: two\nfinished\n{said}\nIt changed \
                no file in its own copy of the repository.") })
    };
    assert_eq!(
        rows,
        [
            start(1, "spin"),
            start(2, "two"),
            ended("did two"),
            json!({ "run": 1, "runEnd": "stopped", "runBy": "runner", "signed": "Runner · run #1",
                "runResult": half, "text": "Run task: spin\nstopped\nIn its own copy of the \
                    repository it changed 1 file: added half.txt. None of that is in the \
                    developer's folder unless they keep it." }),
            json!({ "run": 2, "runSent": "and more", "told": "The developer sent run #2 \
                (Runner) back to work with: and more" }),
            ended("more"),
        ]
    );
}

/// The models the person's other agent offers in the tests of runs.
const MODELS: [(&str, &str); 2] = [("small", "Small"), ("large", "Large")];

// A run named by a model works on that model: its agent is put on it and
// says so before it is sent its task. One whose agent does not take that
// model is not sent its task, and fails saying why.
#[test]
fn a_run_works_on_the_model_named_and_never_on_another() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let prompted = checkout.0.join("prompted");
    // Any message after its last answer would be its task.
    let never_prompted = || {
        shell(&format!(
            "IFS= read -r line && printf '%s\\n' \"$line\" >>'{}'",
            prompted.display()
        ))
    };
    let set_large = || {
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""configId":"model""#,
            r#""value":"large""#,
        ])
    };
    let options = |current: &str| json!({ "configOptions": offering(current, &MODELS) });
    let answer = |id: u64, result: serde_json::Value| {
        Step::Send(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    };

    let mut put_on = opening_as("Runner", offering("small", &MODELS));
    put_on.extend([
        set_large(),
        answer(3, options("large")),
        expect_all(&[r#""method":"session/prompt""#, r#""text":"big""#]),
        chunk("big done"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut kept_small = opening_as("Runner", offering("small", &MODELS));
    kept_small.extend([set_large(), answer(3, options("small")), never_prompted()]);
    let mut no_choice = opening_as("Runner", json!(null));
    no_choice.push(never_prompted());
    let mut not_offered = opening_as("Runner", offering("small", &MODELS[..1]));
    not_offered.push(never_prompted());

    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run large = big")],
        Running {
            runs: vec![put_on, kept_small, no_choice, not_offered],
            models: &MODELS,
            drawn: vec![
                typing(
                    "(run #1 changed no file in its copy)\n",
                    "/run large = kept",
                ),
                typing(
                    "(run #2 changed no file in its copy)\n",
                    "/run large = none",
                ),
                typing(
                    "(run #3 changed no file in its copy)\n",
                    "/run large = other",
                ),
                then("(run #4 changed no file in its copy)\n", || {
                    vec![line("/runs"), Event::InputClosed]
                }),
            ],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        !prompted.exists(),
        "{:?}",
        std::fs::read_to_string(&prompted)
    );
    const KEPT: &str = "failed (its agent kept the model Small)";
    const NONE: &str = "failed (its agent offers no choice of model)";
    const OTHER: &str = "failed (its agent offers no model `large`)";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             [Runner · Large · run #1 · finished]\n\
             \x20 | big done\n\
             (run #1 changed no file in its copy)\n\
             [Runner · run #2 · {KEPT}]\n\
             (run #2 changed no file in its copy)\n\
             [Runner · run #3 · {NONE}]\n\
             (run #3 changed no file in its copy)\n\
             [Runner · run #4 · {OTHER}]\n\
             (run #4 changed no file in its copy)\n"
        )
    );
    // It is shown for a yes with the model's name, and said to be at work
    // on it only once its agent has said so.
    let asked = |task: &str, id: usize| {
        format!(
            "Run by Runner · Large\n{REACH}\nTask:\n  | {task}\nStart this run?\n\
             (run #{id} · Runner · starting, from the files as they are now)\n"
        )
    };
    assert_eq!(
        hints,
        format!(
            "(asking your other agents what they offer)\n\
             {}(run #1 · Runner · Large · working)\n{}{}{}\
             Writer · Fake · idle  \n\
             #1 · run · Runner · Large · finished  big\n\
             #2 · run · Runner · {KEPT}  kept\n\
             #3 · run · Runner · {NONE}  none\n\
             #4 · run · Runner · {OTHER}  other\n",
            asked("big", 1),
            asked("kept", 2),
            asked("none", 3),
            asked("other", 4),
        )
    );
    let rows = rows_of_runs(&record);
    let base = rows[0]["runBase"].as_str().unwrap().to_owned();
    let start = |id: usize, task: &str| {
        json!({ "run": id, "runAgent": "runner", "runSigned": "Runner", "runModel": "large",
            "runTask": task, "runBase": base })
    };
    let failed = |id: usize, task: &str, why: &str| {
        json!({ "run": id, "runEnd": why, "runBy": "runner", "signed": format!("Runner · run \
            #{id}"), "runResult": base, "text": format!("Run task: {task}\n{why}\nIt changed no \
            file in its own copy of the repository.") })
    };
    assert_eq!(
        rows,
        [
            start(1, "big"),
            json!({ "run": 1, "runSigned": "Runner · Large" }),
            json!({ "run": 1, "runEnd": "finished", "runBy": "runner",
                "signed": "Runner · Large · run #1", "runResult": base,
                "text": "Run task: big\nfinished\nbig done\nIt changed no file in its own copy \
                    of the repository." }),
            start(2, "kept"),
            failed(2, "kept", KEPT),
            start(3, "none"),
            failed(3, "none", NONE),
            start(4, "other"),
            failed(4, "other", OTHER),
        ]
    );
}

// Discarding a run deletes its copy on a yes, its agent ended first: one at
// work is stopped, and a folder it closed to its owner is deleted too. A
// run discarded is listed so, and nothing more is done with it.
#[test]
fn a_run_discarded_on_a_yes_is_stopped_and_its_copy_deleted() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let (spun, ended) = (checkout.0.join("spun"), checkout.0.join("ended"));
    support::fifo(&spun);
    let home = |id: &str| checkout.0.join("chats").join("one.runs").join(id);

    let mut first = opening_as("Runner", json!(null));
    first.extend([
        prompt("one"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Runner", json!(null));
    second.extend([
        prompt("two"),
        shell("/bin/mkdir -p locked/in && printf 'x\\n' >locked/in/f"),
        shell("/bin/chmod 0500 locked/in locked"),
        shell(&format!("printf 'x\\n' >'{}'", spun.display())),
        Step::UntilInputCloses,
        shell(&format!("printf 'ended\\n' >'{}'", ended.display())),
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    // Yes to the first run, no then yes to discarding it, and yes to the
    // second run and to discarding it.
    let mut answers = ["yes", "no", "yes", "yes", "yes"].into_iter();
    let mut answer = |asked: &str| (asked == "yes or no? ").then(|| answers.next().unwrap());
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = one")],
        Running {
            runs: vec![first, second],
            models: &[],
            drawn: vec![
                typing("(run #1 changed 1 file in its copy", "/discard 1"),
                typing("(run #1 was not discarded)\n", "/discard 1"),
                then("(run #1 discarded: its copy is deleted)\n", || {
                    assert!(!home("1").exists());
                    [
                        "/diff 1",
                        "/keep 1",
                        "/run 1 = more",
                        "/discard 1",
                        "/run runner = two",
                    ]
                    .map(line)
                    .into()
                }),
                then("(run #2 discarded: its copy is deleted)\n", || {
                    // Its agent had ended before a file of its copy went.
                    assert!(ended.exists());
                    assert!(!home("2").exists());
                    vec![line("/runs"), Event::InputClosed]
                }),
            ],
            beside: vec![then("(run #2 · Runner · working)\n", || {
                assert_eq!(std::fs::read_to_string(&spun).unwrap(), "x\n");
                vec![line("/discard 2")]
            })],
            answer: &mut answer,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(checkout.read("made.txt"), None);
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | made\n\
         (run #1 changed 1 file in its copy: added made.txt)\n\
         (run #1 was not discarded)\n\
         (run #1 discarded: its copy is deleted)\n\
         (run #2 discarded: its copy is deleted)\n"
    );
    let asked = |task: &str, id: usize| {
        format!(
            "Run by Runner\n{REACH}\nTask:\n  | {task}\nStart this run?\n\
             (run #{id} · Runner · starting, from the files as they are now)\n\
             (run #{id} · Runner · working)\n"
        )
    };
    let discard = "? Discard Runner's run #1 (\"one\")? yes ends its agent, then deletes its copy \
        (nothing of it was kept here); no leaves it\n";
    let gone = "(run #1 was discarded: its copy is deleted)\n";
    assert_eq!(
        hints,
        format!(
            "{}\
             (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes the \
             copy; /run 1 = <message> sends it back to work)\n\
             {discard}{discard}{gone}{gone}\
             (run #1 was discarded)\n\
             {gone}{}\
             ? Discard Runner's run #2 (\"two\")? yes stops it, then deletes its copy (nothing of \
             it was kept here); no leaves it\n\
             Writer · Fake · idle  \n\
             #1 · run · Runner · discarded  one\n\
             #2 · run · Runner · discarded  two\n",
            asked("one", 1),
            asked("two", 2),
        )
    );
    // A run discarded at work has no end on record: it was discarded.
    let rows = rows_of_runs(&record);
    let base = rows[0]["runBase"].as_str().unwrap().to_owned();
    let result = rows[1]["runResult"].as_str().unwrap().to_owned();
    assert_ne!(base, result);
    assert_eq!(
        rows,
        [
            json!({ "run": 1, "runAgent": "runner", "runSigned": "Runner", "runTask": "one",
                "runBase": base }),
            json!({ "run": 1, "runEnd": "finished", "runBy": "runner", "signed": "Runner · run #1",
                "runResult": result, "text": "Run task: one\nfinished\nmade\nIn its own copy of \
                    the repository it changed 1 file: added made.txt. None of that is in the \
                    developer's folder unless they keep it." }),
            json!({ "discard": 1 }),
            json!({ "run": 2, "runAgent": "runner", "runSigned": "Runner", "runTask": "two",
                "runBase": base }),
            json!({ "discard": 2 }),
        ]
    );
}

// A chat told to end while a run is at work asks whether to wait for it or
// stop it: stopped, it is drawn as it left its copy; waited for, it is
// drawn as it ended. The chat ends after either.
#[test]
fn quitting_with_a_run_at_work_waits_for_it_or_stops_it() {
    for answer in ["stop", "wait"] {
        let checkout = Checkout::new();
        checkout.write("a.txt", "one\n");
        checkout.git(&["add", "."]);
        checkout.git(&["commit", "--quiet", "-m", "first"]);
        let (spun, release) = (checkout.0.join("spun"), checkout.0.join("release"));
        support::fifo(&spun);
        support::fifo(&release);
        let mut runner = opening_as("Runner", json!(null));
        runner.extend([
            prompt("spin"),
            shell("printf 'half\\n' >half.txt"),
            shell(&format!("printf 'x\\n' >'{}'", spun.display())),
        ]);
        // Waited for, it ends its turn once let go; stopped, it never does.
        if answer == "wait" {
            runner.extend([
                shell(&format!("read -r go <'{}'", release.display())),
                chunk("whole"),
                done(3, "end_turn"),
            ]);
        }
        runner.push(Step::UntilInputCloses);
        let mut writer = opening();
        writer.push(Step::UntilInputCloses);
        let mut answering = |asked: &str| match asked {
            "yes or no? " => Some("yes"),
            "wait or stop? " => Some(answer),
            _ => None,
        };
        let (held, drawn, hints, record) = chat_running(
            &checkout,
            writer,
            vec![line("/run runner = spin")],
            Running {
                runs: vec![runner],
                models: &[],
                drawn: Vec::new(),
                beside: vec![
                    then("(run #1 · Runner · working)\n", || {
                        assert_eq!(std::fs::read_to_string(&spun).unwrap(), "x\n");
                        vec![line("/quit")]
                    }),
                    then("(the chat ends after run #1)\n", || {
                        std::fs::write(&release, "go\n").unwrap();
                        Vec::new()
                    }),
                ]
                .into_iter()
                .take(if answer == "wait" { 2 } else { 1 })
                .collect(),
                answer: &mut answering,
                settle: Duration::ZERO,
                recorded: true,
                asked: None,
                board: None,
            },
        );
        held.unwrap();
        let (ended, said, how, back) = match answer {
            "stop" => ("stopped", "", "(stopping run #1; the chat ends after)", ""),
            _ => (
                "finished",
                "whole\n",
                "(the chat ends after run #1)",
                "; /run 1 = <message> sends it back to work",
            ),
        };
        let quoted = said.lines().map(|line| format!("  | {line}\n"));
        assert_eq!(
            drawn,
            format!(
                "Fake 1.0\n\
                 [Runner · run #1 · {ended}]\n\
                 {}\
                 (run #1 changed 1 file in its copy: added half.txt)\n",
                quoted.collect::<String>()
            )
        );
        assert_eq!(
            hints,
            format!(
                "Run by Runner\n{REACH}\nTask:\n  | spin\nStart this run?\n\
                 (run #1 · Runner · starting, from the files as they are now)\n\
                 (run #1 · Runner · working)\n\
                 ? Still going: run #1. wait ends the chat when that has finished; stop stops it \
                 first\n\
                 {how}\n\
                 (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes \
                 the copy{back})\n"
            )
        );
        let rows = rows_of_runs(&record);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[1]["runEnd"], ended);
        assert_eq!(
            rows[1]["text"],
            format!(
                "Run task: spin\n{ended}\n{said}In its own copy of the repository it changed 1 \
                 file: added half.txt. None of that is in the developer's folder unless they \
                 keep it."
            )
        );
    }
}

// A chat reopened has each run under its number, as its record left it: one
// at work when the chat ended is interrupted, and its copy is read as it
// was left. Its work can be kept and its copy discarded, and a new run
// takes the next number.
#[test]
fn a_reopened_chat_keeps_its_runs_and_numbers_the_next_after_them() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let spun = checkout.0.join("spun");
    support::fifo(&spun);

    let mut first = opening_as("Runner", json!(null));
    first.extend([
        prompt("one"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Runner", json!(null));
    second.extend([
        prompt("two"),
        shell("printf 'half\\n' >half.txt"),
        shell(&format!("printf 'x\\n' >'{}'", spun.display())),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, _, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = one")],
        Running {
            runs: vec![first, second],
            models: &[],
            drawn: vec![typing(
                "(run #1 changed 1 file in its copy",
                "/run runner = two",
            )],
            beside: vec![then("(run #2 · Runner · working)\n", || {
                assert_eq!(std::fs::read_to_string(&spun).unwrap(), "x\n");
                vec![Event::Interrupt]
            })],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();

    let mut third = opening_as("Runner", json!(null));
    third.extend([
        prompt("three"),
        chunk("three done"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/runs")],
        Running {
            runs: vec![third],
            models: &[],
            drawn: vec![
                typing(
                    "(run #2 discarded: its copy is deleted)\n",
                    "/run runner = three",
                ),
                then("(run #3 changed no file in its copy)\n", || {
                    vec![line("/runs"), Event::InputClosed]
                }),
            ],
            beside: vec![
                // Read before anything else of the chat's files is.
                typing("#2 · run · Runner · interrupted  two\n", "/diff 1"),
                typing("/diff 1 <file> shows how one changed", "/diff 2"),
                typing("/diff 2 <file> shows how one changed", "/keep 1"),
                typing("(/undo takes that back", "/discard 2"),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(checkout.read("made.txt").as_deref(), Some("made\n"));
    assert_eq!(checkout.read("half.txt"), None);
    let runs = checkout.0.join("chats").join("one.runs");
    assert!(!runs.join("2").exists());
    assert!(runs.join("3").join("tree").is_dir());
    const KEPT: &str = "The developer kept the work of Runner's run #1 (\"one\") in the files \
        here, changing 1 file: made.txt";
    const ENDED: &str = "Run task: one\nfinished\nmade\nIn its own copy of the repository it \
        changed 1 file: added made.txt. None of that is in the developer's folder unless they \
        keep it.";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             (reopened: 1 turns before this; the last 1 follow)\n\
             [Runner · run #1]\n\
             {ENDED}\n\
             (the agent has not seen these: they go with your next message, shown first)\n\
             ({KEPT})\n\
             (run #2 discarded: its copy is deleted)\n\
             [Runner · run #3 · finished]\n\
             \x20 | three done\n\
             (run #3 changed no file in its copy)\n"
        )
    );
    assert_eq!(
        hints,
        format!(
            "Writer · Fake · idle  \n\
             #1 · run · Runner · finished  one\n\
             #2 · run · Runner · interrupted  two\n\
             Runner's run #1 (\"one\") changed 1 file in its copy:\n\
             \x20 added    made.txt  +1\n\
             /diff 1 <file> shows how one changed; /keep 1 puts them here, asking first.\n\
             Runner's run #2 (\"two\") changed 1 file in its copy:\n\
             \x20 added    half.txt  +1\n\
             /diff 2 <file> shows how one changed; /keep 2 puts them here, asking first.\n\
             To keep what Runner's run #1 (\"one\") changed:\n\
             \x20 made.txt  is added (+1)\n\
             ? Keep this file? yes changes them here; no leaves every file as it is\n\
             (/undo takes that back; each agent is told when it is next sent a message)\n\
             ? Discard Runner's run #2 (\"two\")? yes deletes its copy (nothing of it was kept \
             here); no leaves it\n\
             Run by Runner\n{REACH}\nTask:\n  | three\nStart this run?\n\
             (run #3 · Runner · starting, from the files as they are now)\n\
             (run #3 · Runner · working)\n\
             Writer · Fake · idle  \n\
             #1 · run · Runner · finished, kept  one\n\
             #2 · run · Runner · discarded  two\n\
             #3 · run · Runner · finished  three\n"
        )
    );
    // What the run cut short had done is read from its copy once asked,
    // and kept on record.
    let rows = rows_of_runs(&record);
    let id = |row: usize, key: &str| rows[row][key].as_str().unwrap().to_owned();
    let (base, made, half) = (id(0, "runBase"), id(1, "runResult"), id(3, "runResult"));
    assert!(base != made && made != half && base != half);
    let start = |id: usize, task: &str, base: &str| {
        json!({ "run": id, "runAgent": "runner", "runSigned": "Runner", "runTask": task,
            "runBase": base })
    };
    assert_eq!(
        rows,
        [
            start(1, "one", &base),
            json!({ "run": 1, "runEnd": "finished", "runBy": "runner", "signed": "Runner · run #1",
                "runResult": made, "text": ENDED }),
            start(2, "two", &base),
            json!({ "run": 2, "runResult": half }),
            json!({ "keep": 1, "signed": "Runner", "asked": "one", "was": base,
                "snapshot": made, "told": KEPT }),
            json!({ "discard": 2 }),
            // It begins from the files with the first run's work kept.
            start(3, "three", &made),
            json!({ "run": 3, "runEnd": "finished", "runBy": "runner", "signed": "Runner · run #3",
                "runResult": made, "text": "Run task: three\nfinished\nthree done\nIt changed no \
                    file in its own copy of the repository." }),
        ]
    );
}

// What cannot be done with runs is said, and nothing is started: a command
// without what it needs, a name or number that is no agent's or run's, a
// run at work asked what only an ended one can do, a fourth run while three
// work, and a run with no recorded chat or no Git working tree to copy.
#[test]
fn what_cannot_be_done_with_runs_is_said_and_starts_nothing() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut first = opening_as("Runner", json!(null));
    first.extend([
        prompt("one"),
        chunk("nothing"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let spinning = |task: &str| {
        let mut runner = opening_as("Runner", json!(null));
        runner.extend([prompt(task), Step::UntilInputCloses]);
        runner
    };
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let typed = [
        "/run",
        "/run runner",
        "/run nosuch = x",
        "/run 5 = x",
        "/diff",
        "/diff 5",
        "/keep",
        "/keep x",
        "/discard",
        "/discard 0",
        "/stop 5",
        "/run runner = one",
    ];
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        typed.map(line).into(),
        Running {
            runs: vec![first, spinning("two"), spinning("three"), spinning("four")],
            models: &[],
            drawn: vec![then("(run #1 changed no file in its copy)\n", || {
                ["/keep 1", "/diff 1", "/run runner = two"].map(line).into()
            })],
            beside: vec![
                typing("(run #2 · Runner · working)\n", "/run runner = three"),
                typing("(run #3 · Runner · working)\n", "/run runner = four"),
                then("(run #4 · Runner · working)\n", || {
                    let typed = [
                        "/run runner = five",
                        "/run 1 = more",
                        "/run 2 = more",
                        "/keep 2",
                        "/diff 2",
                    ];
                    let mut typed: Vec<Event> = typed.map(line).into();
                    typed.push(Event::Interrupt);
                    typed
                }),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | nothing\n\
         (run #1 changed no file in its copy)\n"
    );
    let asked = |task: &str, id: usize| {
        format!(
            "Run by Runner\n{REACH}\nTask:\n  | {task}\nStart this run?\n\
             (run #{id} · Runner · starting, from the files as they are now)\n\
             (run #{id} · Runner · working)\n"
        )
    };
    let usage = "Usage: /run <agent or model> = <task>, or /run <number> = <message> to send that \
        run back\n";
    let no_run = "(no run with that number; /runs lists them)\n";
    let full = "(three runs are at work already: /runs lists them, and /stop <number> stops \
        one)\n";
    assert_eq!(
        hints,
        format!(
            "{usage}{usage}\
             (asking your other agents what they offer)\n\
             (no agent or model is called `nosuch`: /model lists them; nothing was sent)\n\
             {no_run}\
             Usage: /diff <run's number> [file]\n\
             {no_run}\
             Usage: /keep <run's number>\n\
             {no_run}\
             Usage: /discard <run's number>\n\
             {no_run}\
             (no active review or run with that number; /runs lists them)\n\
             {}\
             (Runner's run #1 (\"one\") changed no file in its copy: nothing to keep)\n\
             (Runner's run #1 (\"one\") changed no file in its copy)\n\
             {}{}{}\
             {full}{full}\
             (run #2 is still at work)\n\
             (run #2 is still at work: wait for it, or /stop 2)\n\
             (run #2 has no record of its files to show: its files are recorded when its turn \
             ends)\n",
            asked("one", 1),
            asked("two", 2),
            asked("three", 3),
            asked("four", 4),
        )
    );
    // No fifth was started, and nothing more was recorded of the four.
    let rows = rows_of_runs(&record);
    let started: Vec<_> = rows
        .iter()
        .map(|row| (&row["run"], &row["runTask"]))
        .collect();
    assert_eq!(
        started,
        [
            (&json!(1), &json!("one")),
            (&json!(1), &serde_json::Value::Null),
            (&json!(2), &json!("two")),
            (&json!(3), &json!("three")),
            (&json!(4), &json!("four")),
        ]
    );

    // Unrecorded, and where no Git working tree is.
    let cases = [
        (Checkout::new(), false, "(a run needs a recorded chat"),
        (Checkout::plain(), true, "(no run can start here"),
    ];
    for (checkout, recorded, said) in cases {
        checkout.write("a.txt", "one\n");
        let mut writer = opening();
        writer.push(Step::UntilInputCloses);
        let (held, drawn, hints, record) = chat_running(
            &checkout,
            writer,
            vec![line("/run runner = one")],
            Running {
                runs: Vec::new(),
                models: &[],
                drawn: Vec::new(),
                beside: vec![then(said, || vec![Event::InputClosed])],
                answer: &mut yes,
                settle: Duration::ZERO,
                recorded,
                asked: None,
                board: None,
            },
        );
        held.unwrap();
        assert_eq!(drawn, "Fake 1.0\n");
        let why = match recorded {
            false => "(a run needs a recorded chat, to keep its copy beside)",
            true => "(no run can start here: this folder is not in a Git working tree)",
        };
        assert_eq!(hints, format!("{why}\n"));
        assert!(rows_of_runs(&record).is_empty(), "{record}");
    }
}

// A run's work is kept only into the files as the developer was shown them:
// changed in between, nothing is kept, and asking again shows its work
// merged with what they have become.
#[test]
fn a_runs_work_is_not_kept_into_files_that_changed_after_they_were_shown() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("add"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut questions = 0;
    let mut answer = |asked: &str| {
        if asked != "yes or no? " {
            return None;
        }
        questions += 1;
        // The developer changes a file while the first keeping is asked.
        if questions == 2 {
            checkout.write("b.txt", "mine\n");
        }
        Some("yes")
    };
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = add")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                typing("(run #1 changed 1 file in its copy", "/keep 1"),
                typing("(nothing was kept: the files changed after", "/keep 1"),
                then("(The developer kept the work of", || {
                    vec![Event::InputClosed]
                }),
            ],
            beside: Vec::new(),
            answer: &mut answer,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(checkout.read("made.txt").as_deref(), Some("made\n"));
    assert_eq!(checkout.read("b.txt").as_deref(), Some("mine\n"));
    const KEPT: &str = "The developer kept the work of Runner's run #1 (\"add\") in the files \
        here, changing 1 file: made.txt";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             [Runner · run #1 · finished]\n\
             \x20 | made\n\
             (run #1 changed 1 file in its copy: added made.txt)\n\
             (Files here changed outside any agent's turn, by the developer or a program of \
             theirs: added b.txt)\n\
             (nothing was kept: the files changed after you were shown what would be)\n\
             ({KEPT})\n"
        )
    );
    let keep = |since: &str| {
        format!(
            "To keep what Runner's run #1 (\"add\") changed:\n\
             \x20 made.txt  is added (+1)\n\
             {since}\
             ? Keep this file? yes changes them here; no leaves every file as it is\n"
        )
    };
    let since = "The files here have changed since it began: its changes are merged with them.\n";
    assert_eq!(
        hints.split_once("deletes the copy; /run 1 = <message> sends it back to work)\n"),
        Some((
            format!(
                "Run by Runner\n{REACH}\nTask:\n  | add\nStart this run?\n\
                 (run #1 · Runner · starting, from the files as they are now)\n\
                 (run #1 · Runner · working)\n\
                 (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 "
            )
            .as_str(),
            format!(
                "{}{}\
                 (/undo takes that back; each agent is told when it is next sent a message)\n",
                keep(""),
                keep(since)
            )
            .as_str()
        ))
    );
    // It is kept into the files with the developer's change in them.
    let rows = lines_of_record(&record);
    let outside = rows.iter().find(|row| row.get("told").is_some()).unwrap();
    let keep = rows.iter().find(|row| row.get("keep").is_some()).unwrap();
    assert_eq!(keep["was"], outside["snapshot"]);
    assert_eq!(keep["told"], KEPT);
}

// A run's permission request takes the place of a run waiting for a yes,
// which is said; and once nobody is left to answer it, it is refused and
// the run goes on to its end.
#[test]
fn a_runs_permission_request_cancels_a_preview_and_is_refused_once_input_ends() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let ask = checkout.0.join("ask");
    support::fifo(&ask);
    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("one"),
        shell(&format!("read -r go <'{}'", ask.display())),
        permission("r5", "make"),
        answered("r5", "cancelled", None),
        chunk("refused"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    // Yes to the first run; the second waits.
    let mut questions = 0;
    let mut answer = |asked: &str| {
        questions += usize::from(asked == "yes or no? ");
        (asked == "yes or no? " && questions == 1).then_some("yes")
    };
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = one")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: Vec::new(),
            beside: vec![
                typing("(run #1 · Runner · working)\n", "/run runner = two"),
                then("Start this run?\n", || {
                    std::fs::write(&ask, "go\n").unwrap();
                    Vec::new()
                }),
                then("? run #1 · Runner: make\n", || vec![Event::InputClosed]),
            ],
            answer: &mut answer,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | refused\n\
         (run #1 changed no file in its copy)\n"
    );
    assert_eq!(
        hints,
        format!(
            "Run by Runner\n{REACH}\nTask:\n  | one\nStart this run?\n\
             (run #1 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · working)\n\
             Run by Runner\n{REACH}\nTask:\n  | two\nStart this run?\n\
             (run preview cancelled for a run's permission request; use /run again to start \
             it)\n\
             ? run #1 · Runner: make\n\
             \x20 1) Allow   2) Always allow   3) Reject\n"
        )
    );
    // The second was never started.
    let started: Vec<_> = rows_of_runs(&record)
        .into_iter()
        .filter_map(|row| row.get("runTask").cloned())
        .collect();
    assert_eq!(started, [json!("one")]);
}

// Permission requests are shown oldest first, a run's and the writer's
// alike: one a run made while the writer's was shown comes before the
// writer's next.
#[test]
fn permission_requests_are_shown_oldest_first_whoever_made_them() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let got = |name: &str| checkout.0.join(name);
    for fifo in ["run", "writer", "after"] {
        support::fifo(&got(fifo));
    }
    let wait = |fifo: &str| shell(&format!("read -r go <'{}'", got(fifo).display()));
    let go = |fifo: &str| std::fs::write(got(fifo), "go\n").unwrap();
    let (asked, asks) = channel();

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("build"),
        wait("run"),
        permission("r5", "second"),
        answered("r5", "selected", Some("reject")),
        chunk("built"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.extend([
        prompt("go"),
        permission("p7", "first"),
        wait("writer"),
        permission("p8", "third"),
        chunk("asked\n"),
        answered("p7", "selected", Some("allow")),
        answered("p8", "selected", Some("always")),
        wait("after"),
        chunk("ok\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = build")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                // Both came while the first was shown: the run's first.
                typing("asked\n", "1"),
                then("(run #1 changed no file in its copy)\n", || {
                    go("after");
                    Vec::new()
                }),
                then("ok\n", || vec![Event::InputClosed]),
            ],
            beside: vec![
                typing("(run #1 · Runner · working)\n", "go"),
                then("? first\n", || {
                    go("run");
                    asks.recv().unwrap();
                    go("writer");
                    Vec::new()
                }),
                typing("? run #1 · Runner: second\n", "3"),
                typing("? third\n", "2"),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: Some(asked),
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         asked\n\
         [Runner · run #1 · finished]\n\
         \x20 | built\n\
         (run #1 changed no file in its copy)\n\
         [Writer · Fake]\n\
         ok\n"
    );
    let options = "  1) Allow   2) Always allow   3) Reject\n";
    assert_eq!(
        hints.split_once("(run #1 · Runner · working)\n").unwrap().1,
        format!("? first\n{options}? run #1 · Runner: second\n{options}? third\n{options}")
    );
    let ended = rows_of_runs(&record);
    assert_eq!(ended.last().unwrap()["runEnd"], "finished");
}

// What a run's agent says it used is counted apart, as its runs': each turn
// that said its use counted, one that said nothing named as not counted,
// and how full the agent says its context is.
#[test]
fn a_runs_use_is_counted_apart_as_its_agent_said_it() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("count it"),
        update("usage_update", json!({ "used": 1200, "size": 200_000 })),
        chunk("counted"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 7, "inputTokens": 5, "outputTokens": 2 }),
        ),
        prompt("again"),
        chunk("again"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = count it")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                then("(run #1 changed no file in its copy)", || {
                    vec![line("/run 1 = again")]
                }),
                then("(run #1 changed no file in its copy)", || {
                    vec![line("/usage")]
                }),
            ],
            beside: vec![typing("In all: ", "/quit")],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | counted\n\
         (run #1 changed no file in its copy)\n\
         [Runner · run #1 · finished]\n\
         \x20 | again\n\
         (run #1 changed no file in its copy)\n"
    );
    assert_eq!(
        hints,
        format!(
            "Run by Runner\n\
             {REACH}\n\
             Task:\n\
             \x20 | count it\n\
             Start this run?\n\
             (run #1 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · working)\n\
             (run #1 · Runner · sent back to work)\n\
             runner, in runs: 7 tokens in 1 turn: 5 in, 2 out\n\
             \x20   not counted: 1 turn that said nothing\n\
             \x20   context: 1.2k of 200.0k tokens\n\
             In all: 7 tokens, not counting what was not said\n"
        )
    );
}

/// The board's first line.
const BOARD_HEAD: &str = "Board · Up and Down pick · Enter opens one · q goes back to the chat";

// `/board` lists the writer and each run on the whole screen: how each
// stands and what it works on, its plan as its agent last reported it,
// the files it changed and what it said it used. A row opened shows its
// turns; `q` goes back to the list, then to the chat, and nothing was sent.
#[test]
fn the_board_lists_the_writer_and_each_run_and_opens_one() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("look"),
        update(
            "plan",
            json!({ "entries": [
                { "content": "read", "priority": "high", "status": "completed" },
                { "content": "write", "priority": "low", "status": "in_progress" },
            ] }),
        ),
        update("usage_update", json!({ "used": 1200, "size": 200_000 })),
        chunk("looked"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 7, "inputTokens": 5, "outputTokens": 2 }),
        ),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut frames = Vec::new();
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = look")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![then("(run #1 changed no file in its copy)", || {
                vec![line("/board")]
            })],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: Some((
                &mut frames,
                vec![
                    then("> Writer · Fake · idle", || vec![key(Key::Down)]),
                    then("> #1 · run · Runner", || vec![key(Key::Open)]),
                    then("Up and Down scroll", || vec![key(Key::Back)]),
                    then("> #1 · run · Runner", || {
                        vec![key(Key::Back), line("/quit")]
                    }),
                ],
            )),
        },
    );
    held.unwrap();
    let listed = |picked: usize| {
        let mark = |at: usize| if at == picked { "> " } else { "  " };
        Some(vec![
            BOARD_HEAD.to_owned(),
            format!("{}Writer · Fake · idle", mark(0)),
            format!("{}#1 · run · Runner · finished  look", mark(1)),
            "    plan: 1 of 2 done, now: write · files: none in its copy · used: 7 tokens in \
             1 turn, context 1.2k of 200.0k"
                .to_owned(),
        ])
    };
    let opened = [
        "#1 · run · Runner · Up and Down scroll · q goes back to the list",
        "#1 · run · Runner · finished  look",
        "plan: 1 of 2 done, now: write",
        "  done   read",
        "  now    write",
        "files: none in its copy",
        "used: 7 tokens in 1 turn, context 1.2k of 200.0k",
        "",
        "> look",
        "",
        "[Runner · run #1]",
        "Run task: look",
        "finished",
        "looked",
        "It changed no file in its own copy of the repository.",
    ];
    assert_eq!(
        frames,
        [
            Some(Vec::new()),
            listed(0),
            listed(1),
            Some(opened.map(str::to_owned).to_vec()),
            listed(1),
            None,
        ]
    );
    // The board drew nothing in the chat, and sent nothing to anyone.
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | looked\n\
         (run #1 changed no file in its copy)\n"
    );
    assert_eq!(
        hints.split_once("Start this run?\n").unwrap().1,
        "(run #1 · Runner · starting, from the files as they are now)\n\
         (run #1 · Runner · working)\n"
    );
}

// A run's permission request made while the board shows waits there, the
// run listed as needing it, and is shown once the person goes back to the
// chat, where a line answers it.
#[test]
fn a_permission_request_made_while_the_board_shows_waits_on_it() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let release = checkout.0.join("release");
    support::fifo(&release);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("make"),
        shell(&format!("read -r go <'{}'", release.display())),
        permission("r5", "make it"),
        answered("r5", "selected", Some("allow")),
        chunk("made\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut frames = Vec::new();
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = make")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![typing("(run #1 changed no file in its copy)", "/quit")],
            beside: vec![
                typing("(run #1 · Runner · working)", "/board"),
                typing("? run #1 · Runner: make it\n", "1"),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: Some((
                &mut frames,
                vec![
                    then("> Writer · Fake · idle", || {
                        std::fs::write(&release, "go\n").unwrap();
                        Vec::new()
                    }),
                    then("waits for you: make it", || vec![key(Key::Back)]),
                ],
            )),
        },
    );
    held.unwrap();
    let listed = |run: &str| {
        let mut lines = vec![
            BOARD_HEAD.to_owned(),
            "> Writer · Fake · idle".to_owned(),
            format!("  #1 · run · Runner · {run}"),
        ];
        if run.starts_with("needs permission") {
            lines.push("    waits for you: make it".to_owned());
        }
        Some(lines)
    };
    assert_eq!(
        frames,
        [
            Some(Vec::new()),
            listed("working  make"),
            listed("needs permission  make"),
            None,
        ]
    );
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | made\n\
         (run #1 changed no file in its copy)\n"
    );
    // The request was shown only once the board was gone.
    assert_eq!(
        hints.split_once("Start this run?\n").unwrap().1,
        "(run #1 · Runner · starting, from the files as they are now)\n\
         (run #1 · Runner · working)\n\
         ? run #1 · Runner: make it\n\
         \x20 1) Allow   2) Always allow   3) Reject\n"
    );
}

// A run whose turn ends while the board shows is listed as it ended, with
// the files it changed, without the board being opened again.
#[test]
fn a_run_that_ends_while_the_board_shows_is_listed_with_its_files() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let release = checkout.0.join("release");
    support::fifo(&release);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("make"),
        shell(&format!("read -r go <'{}'", release.display())),
        shell("printf 'b\\n' >b.txt"),
        chunk("made\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut frames = Vec::new();
    let (held, drawn, _, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = make")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: Vec::new(),
            beside: vec![typing("(run #1 · Runner · working)", "/board")],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: Some((
                &mut frames,
                vec![
                    then("> Writer · Fake · idle", || {
                        std::fs::write(&release, "go\n").unwrap();
                        Vec::new()
                    }),
                    then("files: added b.txt", || vec![key(Key::Back), line("/quit")]),
                ],
            )),
        },
    );
    held.unwrap();
    let listed = |run: &[&str]| {
        let mut lines = vec![BOARD_HEAD.to_owned(), "> Writer · Fake · idle".to_owned()];
        lines.extend(run.iter().map(|line| (*line).to_owned()));
        Some(lines)
    };
    assert_eq!(
        frames,
        [
            Some(Vec::new()),
            listed(&["  #1 · run · Runner · working  make"]),
            listed(&[
                "  #1 · run · Runner · finished  make",
                "    files: added b.txt · used: 1 turn said nothing",
            ]),
            None,
        ]
    );
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | made\n\
         (run #1 changed 1 file in its copy: added b.txt)\n"
    );
}

// Any other question takes the screen back from the board, to be answered
// at the chat; a key pressed as the board went acts on nothing.
#[test]
fn a_question_takes_the_screen_back_from_the_board() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut frames = Vec::new();
    let mut no = |asked: &str| (asked == "yes or no? ").then_some("no");
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![
            line("/board"),
            line("/run runner = look"),
            key(Key::Down),
            key(Key::Open),
        ],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: Vec::new(),
            beside: vec![typing("(run declined)", "/quit")],
            answer: &mut no,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: Some((&mut frames, Vec::new())),
        },
    );
    held.unwrap();
    assert_eq!(frames, [Some(Vec::new()), None]);
    assert_eq!(drawn, "Fake 1.0\n");
    assert_eq!(
        hints,
        format!(
            "Run by Runner\n\
             {REACH}\n\
             Task:\n\
             \x20 | look\n\
             Start this run?\n\
             (run declined)\n"
        )
    );
    assert_eq!(rows_of_runs(&record), Vec::<serde_json::Value>::new());
}

// Where no terminal can show the board, `/board` says so and sends
// nothing: what /runs lists is there instead.
#[test]
fn the_board_is_shown_only_at_a_terminal() {
    const NO_BOARD: &str = "(the board needs the chat at a terminal: /runs lists the writer, \
        and each review and run)\n";
    let quiet = || {
        let mut steps = opening();
        steps.push(Step::UntilInputCloses);
        steps
    };
    let (held, drawn, hints) = chat_at_a_terminal(
        quiet(),
        vec![line("/board"), Event::InputClosed],
        vec![],
        Some(vec![]),
    );
    held.unwrap();
    assert_eq!((drawn.as_str(), hints.as_str()), ("Fake 1.0\n", NO_BOARD));
    let (held, drawn) = chat(quiet(), vec![line("/board"), Event::InputClosed], vec![]);
    held.unwrap();
    assert_eq!(drawn, format!("Fake 1.0\n{NO_BOARD}"));
}

// A review on the board: how it stands, with the plan its agent reported,
// and, opened, its question and what it has answered so far, then all of
// it once it has ended.
#[test]
fn the_board_shows_a_reviews_plan_and_its_answer_as_it_comes() {
    use telmoni::chat::reviews::Worker;
    let dir = scratch();
    let release = dir.join("release");
    support::fifo(&release);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    plant_agent(&dir.join("writer"), &writer);
    let mut review = opening_offering(offering("small", &[("small", "Small")]));
    review.extend([
        prompt("look it over"),
        update(
            "plan",
            json!({ "entries": [
                { "content": "read the change", "priority": "high", "status": "in_progress" },
            ] }),
        ),
        chunk("one thing"),
        shell(&format!("read -r go <'{}'", release.display())),
        chunk(", and another"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("review"), &review);
    let (tx, rx) = channel();
    let agent = Agent::start(&dir.join("writer"), &[], &dir, None, {
        let tx = tx.clone();
        move |message| {
            let _ = tx.send(Event::Agent(0, message));
        }
    })
    .unwrap();
    tx.send(line("/ask reviewer look it over")).unwrap();
    let mut drawn = Acting {
        text: Vec::new(),
        from: 0,
        thens: VecDeque::new(),
        sender: tx.clone(),
    };
    let mut hints = Acting {
        text: Vec::new(),
        from: 0,
        thens: VecDeque::from([typing("(review #1 · reviewer · Small · working)", "/board")]),
        sender: tx.clone(),
    };
    let mut frames = Vec::new();
    let mut showing = Showing {
        frames: Some(&mut frames),
        thens: VecDeque::from([
            then("now: read the change", || {
                vec![key(Key::Down), key(Key::Open)]
            }),
            then("[so far]", || {
                std::fs::write(&release, "go\n").unwrap();
                Vec::new()
            }),
            then("[reviewer · Small · review #1]", || {
                vec![key(Key::Back), key(Key::Back), line("/quit")]
            }),
        ]),
        sender: tx.clone(),
    };
    let mut board = |frame| showing.show(frame);
    let shown = std::cell::Cell::new(None);
    let mut editor = |question: Option<telmoni::chat::Question>| {
        if question != shown.get()
            && let Some((time, "yes or no? ")) = question
        {
            tx.send(Event::Edited("yes".to_owned(), Some(time)))
                .unwrap();
        }
        shown.set(question);
    };
    let launch = |id: &str, number, question: String| {
        assert_eq!((id, number), ("reviewer", 1));
        let (cwd, command) = (dir.clone(), dir.join("review"));
        Ok(Worker::start(
            number,
            question,
            tx.clone(),
            move |_, sink| Ok((Agent::start(&command, &[], &cwd, None, sink)?, cwd)),
        ))
    };
    run(
        agent,
        &rx,
        &mut drawn,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut editor),
            names: None,
            board: Some(&mut board),
            settle: Duration::ZERO,
            colour: false,
        }),
        Place {
            cwd: &dir,
            first: "writer",
            agents: vec![("reviewer".into(), "Reviewer".into())],
            others: &Vec::new,
            start: &|_, _| anyhow::bail!("unexpected handoff"),
            review: &launch,
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: None,
            record: Some(dir.join("chat.jsonl")),
            files: None,
        },
    )
    .unwrap();
    showing.done();
    let frame = |lines: &[&str]| Some(lines.iter().map(|line| (*line).to_owned()).collect());
    let listed = frame(&[
        BOARD_HEAD,
        "> Writer · Fake · idle",
        "  #1 · review · reviewer · Small · working  look it over",
        "    plan: 0 of 1 done, now: read the change",
    ]);
    let ended = frame(&[
        "#1 · review · reviewer · Small · Up and Down scroll · q goes back to the list",
        "#1 · review · reviewer · Small · finished  look it over",
        "plan: 0 of 1 done, now: read the change",
        "  now    read the change",
        "used: 1 review said nothing",
        "",
        "> look it over",
        "",
        "[reviewer · Small · review #1]",
        "Review question: look it over",
        "finished",
        "one thing, and another",
    ]);
    assert!(frames.contains(&listed), "{frames:#?}");
    assert!(frames.contains(&ended), "{frames:#?}");
    assert_eq!(frames.last(), Some(&None));
    let drawn = String::from_utf8(drawn.text).unwrap();
    assert!(
        drawn.ends_with(
            "[reviewer · Small · review #1 · finished]\n\
             \x20 | one thing, and another\n"
        ),
        "{drawn}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `text` with each length of time it gives in seconds, as 3s, as `Ts`:
/// how long tests and runs take is the machine's.
fn timeless(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        let starts = chars[at].is_ascii_digit() && (at == 0 || matches!(chars[at - 1], ' ' | '('));
        if starts {
            let mut end = at;
            while end < chars.len() && chars[end].is_ascii_digit() {
                end += 1;
            }
            let after = chars.get(end + 1).is_some_and(|c| c.is_alphanumeric());
            if chars.get(end) == Some(&'s') && !after {
                out.push_str("Ts");
                at = end + 1;
                continue;
            }
        }
        out.push(chars[at]);
        at += 1;
    }
    out
}

/// The settings of a project whose tests pass where `made.txt` is.
const MADE_TESTS: &str = "if test -f made.txt; then echo made.txt is there; else echo made.txt \
    is missing; exit 1; fi";

/// What an evaluation's preview says each of its runs reaches.
fn each_reaches() -> String {
    REACH.replacen("A run", "Each run", 1).replace(
        " No chat history is sent.",
        " All begin from the same files. No chat history is sent.",
    )
}

/// The lines of this machine's record of evaluations, in `checkout`, as
/// they are written, without when.
fn evaluations_in(checkout: &Checkout) -> Vec<serde_json::Value> {
    let read = std::fs::read_to_string(checkout.0.join("evaluations.jsonl")).unwrap_or_default();
    lines_of_record(&read)
}

/// The lines of a record of evaluations, without how long each thing took.
fn untimed(mut rows: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    for row in &mut rows {
        let fields = row.as_object_mut().unwrap();
        fields.remove("worked");
        for tests in ["before", "tests"] {
            if let Some(tests) = fields
                .get_mut(tests)
                .and_then(|tests| tests.as_object_mut())
            {
                tests.remove("took");
            }
        }
    }
    rows
}

// An evaluation gives each agent or model the same task, in a run of its
// own from the same files, once the person has seen it all and said yes.
// The project's tests run on those files and on what each run left, each
// time in a checkout of their own, and the runs are compared once nothing
// of them is at work: whether each finished, its tests beside how they went
// before, what it changed, how long it worked, what it said it used and
// what it asked. The record of the folder's evaluations holds it all, and
// no file of the developer's changed.
#[test]
fn an_evaluation_runs_each_from_the_same_files_tests_them_and_compares_them() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write(
        ".telmoni/settings.json",
        &json!({ "test": MADE_TESTS }).to_string(),
    );
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let before = checkout.state();
    let (first, second) = (checkout.0.join("first"), checkout.0.join("second"));
    support::fifo(&first);
    support::fifo(&second);
    let waits = |fifo: &std::path::Path| shell(&format!("read -r go <'{}'", fifo.display()));

    // The first waits for the tests on the files as they began, and the
    // second for the first's: one thing at a time is drawn.
    let mut small = vec![waits(&first)];
    small.extend(opening_as("Runner", offering("small", &MODELS)));
    small.extend([
        prompt("make it"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made it"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 1200, "inputTokens": 1000, "outputTokens": 200 }),
        ),
        Step::UntilInputCloses,
    ]);
    let mut large = vec![waits(&second)];
    large.extend(opening_as("Runner", offering("small", &MODELS)));
    large.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"large""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("large", &MODELS) } })),
        prompt("make it"),
        chunk("left it"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let release = |fifo: &std::path::Path| std::fs::write(fifo, b"go\n").unwrap();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/eval small,large = make it")],
        Running {
            runs: vec![small, large],
            models: &MODELS,
            drawn: vec![
                then("on the files it began from, in", || {
                    release(&first);
                    Vec::new()
                }),
                then("(run #1's tests passed", || {
                    release(&second);
                    Vec::new()
                }),
                then("deletes its copy)\n", || vec![Event::InputClosed]),
            ],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        timeless(&drawn),
        "Fake 1.0\n\
         (evaluation #1: the tests failed (exit 1) on the files it began from, in Ts)\n\
         [Runner · Small · run #1 · finished]\n\
         \x20 | made it\n\
         (run #1 changed 1 file in its copy: added made.txt)\n\
         (run #1's tests passed, in Ts)\n\
         [Runner · Large · run #2 · finished]\n\
         \x20 | left it\n\
         (run #2 changed no file in its copy)\n\
         (run #2's tests failed (exit 1), in Ts)\n\
         \x20 the last lines they printed:\n\
         \x20 | made.txt is missing\n\
         Evaluation #1 · make it\n\
         \x20 before it began: tests failed (exit 1) (Ts)\n\
         \x20 #1 · Runner · Small · finished\n\
         \x20   tests passed, failing before (Ts) · changed 1 file, +1 -0 · worked Ts · 1.2k \
         tokens in 1 turn · 0 permission requests\n\
         \x20 #2 · Runner · Large · finished\n\
         \x20   tests failed (exit 1), as before (Ts) · changed no file · worked Ts · 1 turn \
         said nothing · 0 permission requests\n\
         (/diff <number> shows what a run changed; /keep <number> puts its changes here, \
         asking first; /discard <number> deletes its copy)\n"
    );
    assert_eq!(
        timeless(&hints),
        format!(
            "(asking your other agents what they offer)\n\
             Evaluation by Runner · Small, Runner · Large\n\
             {}\n\
             Task:\n\
             \x20 | make it\n\
             Tests: `{MADE_TESTS}`, as .telmoni/settings.json names them, run on the files it \
             begins from, and on each run's as each turn ends, each time in a checkout of their \
             own, for at most 10m Ts\n\
             Start this evaluation?\n\
             (evaluation #1 · runs #1 and #2 · compared once each has ended its turn and been \
             tested)\n\
             (run #1 · Runner · starting, from the files as they are now)\n\
             (run #2 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · Small · working)\n\
             (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes the \
             copy; /run 1 = <message> sends it back to work)\n\
             (run #2 · Runner · Large · working)\n",
            each_reaches()
        )
    );
    assert_eq!(checkout.state(), before);
    assert_eq!(checkout.read("made.txt"), None);
    // Each tests' checkout went with them; each run's copy stays.
    let runs = checkout.0.join("chats").join("one.runs");
    let mut left: Vec<String> = std::fs::read_dir(&runs)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["1", "2"]);

    let rows = untimed(evaluations_in(&checkout));
    let base = rows[0]["base"].as_str().unwrap().to_owned();
    let head = checkout.git(&["rev-parse", "HEAD"]).trim_end().to_owned();
    let work = checkout.work().to_string_lossy().into_owned();
    let result = |row: &serde_json::Value| row["result"].as_str().unwrap().to_owned();
    assert_eq!(result(&rows[3]), base);
    assert_eq!(
        rows,
        [
            json!({ "evaluation": 1, "cwd": work, "chat": "one", "task": "make it",
                "base": base, "head": head, "test": MADE_TESTS, "runs": [
                    { "run": 1, "agent": "runner", "model": "small", "by": "Runner · Small" },
                    { "run": 2, "agent": "runner", "model": "large", "by": "Runner · Large" },
                ] }),
            json!({ "evaluation": 1, "cwd": work,
                "before": { "passed": false, "ended": "failed (exit 1)" } }),
            json!({ "evaluation": 1, "cwd": work, "run": 1, "by": "Runner · Small",
                "state": "finished", "tests": { "passed": true, "ended": "passed" },
                "files": 1, "added": 1, "removed": 0, "tokens": 1200, "requests": 0,
                "result": result(&rows[2]) }),
            json!({ "evaluation": 1, "cwd": work, "run": 2, "by": "Runner · Large",
                "state": "finished", "tests": { "passed": false, "ended": "failed (exit 1)" },
                "files": 0, "added": 0, "removed": 0, "tokens": null, "requests": 0,
                "result": base }),
        ]
    );
    // The chat's own record says which runs are the evaluation's, and how
    // the tests went on each one's files, for it reopened.
    let evals: Vec<serde_json::Value> = lines_of_record(&record)
        .into_iter()
        .filter(|row| {
            ["eval", "runEval", "runTests"]
                .iter()
                .any(|key| row.get(key).is_some())
        })
        .collect();
    let keys: Vec<Vec<&str>> = evals
        .iter()
        .map(|row| {
            let mut keys: Vec<&str> = row
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort_unstable();
            keys
        })
        .collect();
    assert_eq!(
        keys,
        [
            vec!["eval", "evalBase", "evalRuns", "evalTask", "evalTest"],
            vec![
                "run",
                "runAgent",
                "runBase",
                "runEval",
                "runModel",
                "runSigned",
                "runTask",
                "runTest"
            ],
            vec![
                "run",
                "runAgent",
                "runBase",
                "runEval",
                "runModel",
                "runSigned",
                "runTask",
                "runTest"
            ],
            vec!["eval", "evalBefore"],
            vec!["run", "runTested", "runTests"],
            vec!["run", "runTested", "runTests"],
        ]
    );

    // Run #1 sent back and its last files left untested as the chat ended:
    // reopened, its tests are not said of files they never ran on.
    let chat = checkout.0.join("chats").join("one.jsonl");
    let mut kept = std::fs::read_to_string(&chat).unwrap();
    for row in [
        json!({ "run": 1, "runSent": "again" }),
        json!({ "run": 1, "runEnd": "finished", "runResult": base }),
    ] {
        kept.push_str(&format!("{row}\n"));
    }
    std::fs::write(&chat, kept).unwrap();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, _, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval 1"), Event::InputClosed],
        Running {
            runs: Vec::new(),
            models: &MODELS,
            drawn: Vec::new(),
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        timeless(&drawn).ends_with(
            "Evaluation #1 · make it\n\
             \x20 before it began: tests failed (exit 1) (Ts)\n\
             \x20 #1 · Runner · Small · finished\n\
             \x20   tests not run on its last files · changed no file · worked Ts · 1.2k tokens \
             in 1 turn · 0 permission requests\n\
             \x20 #2 · Runner · Large · finished\n\
             \x20   tests failed (exit 1), as before (Ts) · changed no file · worked Ts · 1 turn \
             said nothing · 0 permission requests\n\
             (/diff <number> shows what a run changed; /keep <number> puts its changes here, \
             asking first; /discard <number> deletes its copy)\n"
        ),
        "{drawn}"
    );
    // Shown again, nothing more is recorded.
    assert_eq!(evaluations_in(&checkout).len(), 4);
}

// Keeping one of an evaluation's runs records the choice and offers to
// discard the others, which a yes does. A reopened chat compares it again
// as its record left it.
#[test]
fn keeping_a_run_of_an_evaluation_is_recorded_and_the_others_can_go() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let second = checkout.0.join("second");
    support::fifo(&second);

    let mut small = opening_as("Runner", offering("small", &MODELS));
    small.extend([
        prompt("make it"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made it"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 40, "inputTokens": 30, "outputTokens": 10 }),
        ),
        Step::UntilInputCloses,
    ]);
    let mut large = vec![shell(&format!("read -r go <'{}'", second.display()))];
    large.extend(opening_as("Runner", offering("small", &MODELS)));
    large.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"large""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("large", &MODELS) } })),
        prompt("make it"),
        shell("printf 'other\\n' >other.txt"),
        chunk("made another"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval small,large = make it")],
        Running {
            runs: vec![small, large],
            models: &MODELS,
            drawn: vec![
                then("(run #1 changed 1 file in its copy", || {
                    std::fs::write(&second, b"go\n").unwrap();
                    Vec::new()
                }),
                typing("deletes its copy)\n", "/keep 1"),
                then("(run #2 discarded: its copy is deleted)\n", || {
                    vec![Event::InputClosed]
                }),
            ],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        timeless(&drawn).ends_with(
            "Evaluation #1 · make it\n\
             \x20 tests: none (.telmoni/settings.json names no test command)\n\
             \x20 #1 · Runner · Small · finished\n\
             \x20   no tests · changed 1 file, +1 -0 · worked Ts · 40 tokens in 1 turn · 0 \
             permission requests\n\
             \x20 #2 · Runner · Large · finished\n\
             \x20   no tests · changed 1 file, +1 -0 · worked Ts · 1 turn said nothing · 0 \
             permission requests\n\
             (/diff <number> shows what a run changed; /keep <number> puts its changes here, \
             asking first; /discard <number> deletes its copy)\n\
             (The developer kept the work of Runner · Small's run #1 (\"make it\") in the files \
             here, changing 1 file: made.txt)\n\
             (run #2 discarded: its copy is deleted)\n"
        ),
        "{drawn}"
    );
    assert!(
        hints.contains(
            "Tests: none: .telmoni/settings.json names no test command, so the runs are \
             compared without them\n"
        ),
        "{hints}"
    );
    assert!(
        hints.ends_with(
            "(/undo takes that back; each agent is told when it is next sent a message)\n\
             ? Discard the other run of evaluation #1 (#2)? yes deletes its copy, stopping any \
             still at work; no leaves them\n"
        ),
        "{hints}"
    );
    assert_eq!(checkout.read("made.txt").as_deref(), Some("made\n"));
    assert_eq!(checkout.read("other.txt"), None);
    let runs = checkout.0.join("chats").join("one.runs");
    assert!(runs.join("1").exists());
    assert!(!runs.join("2").exists());
    let rows = untimed(evaluations_in(&checkout));
    let work = checkout.work().to_string_lossy().into_owned();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[3], json!({ "evaluation": 1, "cwd": work, "kept": 1 }));

    // Reopened, the chat compares it as it stands: one kept, one gone.
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval 1"), line("/eval 2"), Event::InputClosed],
        Running {
            runs: Vec::new(),
            models: &MODELS,
            drawn: Vec::new(),
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        timeless(&drawn).ends_with(
            "Evaluation #1 · make it\n\
             \x20 tests: none (.telmoni/settings.json names no test command)\n\
             \x20 #1 · Runner · Small · finished, kept\n\
             \x20   no tests · changed 1 file, +1 -0 · worked Ts · 40 tokens in 1 turn · 0 \
             permission requests\n\
             \x20 #2 · Runner · Large · discarded\n\
             \x20   no tests · changed 1 file, +1 -0 · worked Ts · 1 turn said nothing · 0 \
             permission requests\n\
             (/diff <number> shows what a run changed; /keep <number> puts its changes here, \
             asking first; /discard <number> deletes its copy)\n"
        ),
        "{drawn}"
    );
    assert!(
        hints.ends_with(
            "(this chat holds no evaluation #2: telmoni eval list lists this folder's)\n"
        ),
        "{hints}"
    );
    // Shown again, nothing more is recorded.
    assert_eq!(evaluations_in(&checkout).len(), 4);
}

// An evaluation names each agent or model once, three at most; with no
// task it gives them the last request in the chat, and nothing starts
// without a yes. A chat that is not recorded starts none.
#[test]
fn an_evaluation_is_asked_for_plainly_and_starts_only_on_a_yes() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut writer = opening();
    writer.extend([
        prompt("make it"),
        chunk("on it"),
        done(3, "end_turn"),
        prompt("make it well"),
        chunk("again"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut no = |asked: &str| (asked == "yes or no? ").then_some("no");
    let (held, _, hints, _) = chat_running(
        &checkout,
        writer,
        vec![
            line("make it"),
            line("make it well"),
            line("/eval"),
            line("/eval a,b,c,d = x"),
            line("/eval small,,large = x"),
            line("/eval small,small = x"),
            line("/eval nosuch = x"),
            line("/eval 3"),
            line("/eval small,large"),
        ],
        Running {
            runs: Vec::new(),
            models: &MODELS,
            drawn: Vec::new(),
            beside: vec![then("(evaluation declined)", || vec![Event::InputClosed])],
            answer: &mut no,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let usage = "Usage: /eval <agents or models, between commas> = <task>, or with no task the \
                 last request in this chat; /eval <number> shows that evaluation's comparison";
    assert_eq!(
        timeless(&hints),
        format!(
            "{usage}\n\
             (an evaluation tries at most three agents or models)\n\
             {usage}\n\
             (asking your other agents what they offer)\n\
             (`small` names one named before it: an evaluation tries each once)\n\
             (no agent or model is called `nosuch`: /model lists them; nothing was sent)\n\
             (this chat holds no evaluation #3: telmoni eval list lists this folder's)\n\
             Evaluation by Runner · Small, Runner · Large\n\
             {}\n\
             Task:\n\
             \x20 | make it well\n\
             Tests: none: .telmoni/settings.json names no test command, so the runs are \
             compared without them\n\
             Start this evaluation?\n\
             (evaluation declined)\n",
            each_reaches()
        )
    );
    assert_eq!(evaluations_in(&checkout), Vec::<serde_json::Value>::new());
    assert!(!checkout.0.join("chats").join("one.runs").exists());

    // Unrecorded, a chat keeps no copies beside it, and starts none.
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_running(
        &Checkout::new(),
        writer,
        vec![line("/eval small = x")],
        Running {
            runs: Vec::new(),
            models: &MODELS,
            drawn: Vec::new(),
            beside: vec![then("its runs' copies beside and its record)\n", || {
                vec![Event::InputClosed]
            })],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: false,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        hints.ends_with(
            "(an evaluation needs a recorded chat, to keep its runs' copies beside and its \
             record)\n"
        ),
        "{hints}"
    );
}

// With one model an evaluation is a trial run. Discarding the last of its
// runs, none kept, records that none was.
#[test]
fn an_evaluation_whose_runs_are_all_discarded_records_that_none_was_kept() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut small = opening_as("Runner", offering("small", &MODELS));
    small.extend([
        prompt("try it"),
        permission("r5", "make"),
        answered("r5", "selected", Some("allow")),
        chunk("tried"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, _, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval small = try it")],
        Running {
            runs: vec![small],
            models: &MODELS,
            drawn: vec![
                typing("deletes its copy)\n", "/discard 1"),
                then("as its record now says)\n", || vec![Event::InputClosed]),
            ],
            beside: vec![typing("? run #1 · Runner · Small: make\n", "1")],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        drawn.ends_with(
            "(run #1 discarded: its copy is deleted)\n\
             (evaluation #1: none of its runs was kept, as its record now says)\n"
        ),
        "{drawn}"
    );
    // The permission it asked for is counted.
    assert!(
        timeless(&drawn).contains("worked Ts · 1 turn said nothing · 1 permission request\n"),
        "{drawn}"
    );
    let rows = evaluations_in(&checkout);
    let work = checkout.work().to_string_lossy().into_owned();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1]["requests"], 1);
    assert_eq!(
        rows[2],
        json!({ "evaluation": 1, "cwd": work, "none": true })
    );
}

// A run's files are tested as its turn ends where the project names its
// tests, as its preview says; discarded while they are at work, they are
// ended and their checkout goes before its copy does.
#[test]
fn a_runs_tests_are_shown_first_and_end_when_it_is_discarded() {
    let checkout = Checkout::new();
    let (started, never) = (checkout.0.join("started"), checkout.0.join("never"));
    support::fifo(&never);
    let waits = format!(
        "printf go >'{}'; read -r go <'{}'",
        started.display(),
        never.display()
    );
    checkout.write("a.txt", "one\n");
    checkout.write(
        ".telmoni/settings.json",
        &json!({ "test": waits }).to_string(),
    );
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("make it"),
        chunk("made"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let tests = checkout.0.join("chats").join("one.runs").join("tests-1");
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = make it")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                then("(run #1 changed no file in its copy)\n", || {
                    vec![line("/runs"), line("/discard 1")]
                }),
                then("(run #1 discarded: its copy is deleted)", || {
                    assert!(!tests.exists());
                    vec![Event::InputClosed]
                }),
            ],
            // Its tests are at work, on a thread of their own, once they
            // have begun: the yes is read only after this.
            beside: vec![then("? Discard Runner's run #1", || {
                while !started.exists() {
                    std::thread::yield_now();
                }
                Vec::new()
            })],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        timeless(&hints).starts_with(&format!(
            "Run by Runner\n\
             {REACH}\n\
             Task:\n\
             \x20 | make it\n\
             Tests: `{}`, as .telmoni/settings.json names them, run on its files after each of \
             its turns, each time in a checkout of their own, for at most \
             10m Ts\n\
             Start this run?\n",
            waits
        )),
        "{hints}"
    );
    assert!(
        hints.contains("#1 · run · Runner · finished, testing  make it\n"),
        "{hints}"
    );
    assert!(
        hints.contains("? Discard Runner's run #1 (\"make it\")? yes ends its agent, then deletes"),
        "{hints}"
    );
    assert!(!drawn.contains("tests"), "{drawn}");
    assert!(!tests.exists());
    assert!(!checkout.0.join("chats").join("one.runs").join("1").exists());
}

// Quitting while an evaluation's tests run on the files it began from names
// them among what is going; stopping them ends them, with their checkout,
// and its record and comparison say they were stopped.
#[test]
fn quitting_during_an_evaluations_tests_names_them_and_stops_them() {
    let checkout = Checkout::new();
    let (started, never) = (checkout.0.join("started"), checkout.0.join("never"));
    support::fifo(&never);
    // They wait only where the run's file is not: on the files it began from.
    let waits = format!(
        "test -f made.txt || {{ printf go >'{}'; read -r go <'{}'; }}",
        started.display(),
        never.display()
    );
    checkout.write("a.txt", "one\n");
    checkout.write(
        ".telmoni/settings.json",
        &json!({ "test": waits }).to_string(),
    );
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut small = opening_as("Runner", offering("small", &MODELS));
    small.extend([
        prompt("make it"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let before = checkout.0.join("chats").join("one.runs").join("tests-1");
    let mut stop = |asked: &str| match asked {
        "yes or no? " => Some("yes"),
        "wait or stop? " => Some("stop"),
        _ => None,
    };
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval small = make it")],
        Running {
            runs: vec![small],
            models: &MODELS,
            drawn: vec![then("(run #1's tests passed", || {
                // The tests on the files it began from are at work, on a
                // thread of their own.
                while !started.exists() {
                    std::thread::yield_now();
                }
                vec![line("/quit")]
            })],
            beside: Vec::new(),
            answer: &mut stop,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        hints.contains(
            "? Still going: evaluation #1's tests. wait ends the chat when that has finished; \
             stop stops it first\n"
        ),
        "{hints}"
    );
    assert!(
        drawn.contains("(evaluation #1: the tests on the files it began from were stopped)\n"),
        "{drawn}"
    );
    assert!(
        drawn.contains("  before it began: tests not run (stopped)\n"),
        "{drawn}"
    );
    assert!(!before.exists());
    let rows = evaluations_in(&checkout);
    assert_eq!(rows[1]["before"], json!({ "not": "stopped" }));
}

// ---- Memories: facts the developer saves for a folder, given to each agent
// that works there.

/// How the block of a folder's memories begins.
const MEMORIES: &str = "Memories the developer saved for this folder with Telmoni, newest first. \
    Each holds for every agent working here:";

/// The block of the memories `facts`, newest first, each with its number.
fn memories_block(facts: &[(usize, &str)]) -> String {
    let mut block = MEMORIES.to_owned();
    for (number, fact) in facts {
        block.push_str(&format!("\n#{number}: {fact}"));
    }
    block
}

/// `block` as the person is shown it: each line quoted.
fn quoted(block: &str) -> String {
    block.lines().map(|line| format!("  | {line}\n")).collect()
}

/// The rows of the memories kept beside `checkout`, without their times.
fn memories_in(checkout: &Checkout) -> Vec<serde_json::Value> {
    let path = checkout.0.join("memories.jsonl");
    lines_of_record(&std::fs::read_to_string(path).unwrap_or_default())
}

/// Saves memory `number` for `checkout`'s folder as another chat would,
/// while this one waits: its line as the record keeps it.
fn saved_elsewhere(checkout: &Checkout, number: usize) {
    let row = json!({ "memory": number, "cwd": checkout.work(), "fact": "saved elsewhere",
        "by": "developer" });
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(checkout.0.join("memories.jsonl"))
        .unwrap();
    writeln!(file, "{row}").unwrap();
}

/// Saves `facts` for `checkout`'s folder in a chat of their own, which is
/// not recorded.
fn remembered(checkout: &Checkout, facts: &[&str]) {
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut typed: Vec<Event> = facts
        .iter()
        .map(|fact| line(&format!("/remember {fact}")))
        .collect();
    typed.push(Event::InputClosed);
    let (held, _, hints, _) = chat_running(
        checkout,
        writer,
        typed,
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: Vec::new(),
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: false,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let saved = "(each agent here is told it with its next message, and each session that \
                 starts here opens with it)\n";
    assert_eq!(hints, saved.repeat(facts.len()));
}

// A memory saved before a session opens is in the block it opens with,
// once, and is not told to it again; one saved after is told to it with its
// next message. The chat reopened says what each session was given, and the
// next chat in the folder opens its first session with them.
#[test]
fn a_memory_is_told_at_once_and_opens_each_new_session_in_its_folder() {
    let checkout = Checkout::new();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = opening();
    writer.extend([
        keeping(&got("first")),
        chunk("FIRST ANSWER"),
        done(3, "end_turn"),
        keeping(&got("second")),
        chunk("SECOND ANSWER"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let fact = "Tests run with make check, never with cargo test alone";
    let later = "Never edit vendor/";
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        // Saved on one line, whatever space it was typed with.
        vec![
            line("/remember  Tests run with make  check,\tnever with cargo test alone "),
            line("/brief"),
            line("hello"),
        ],
        Running {
            runs: Vec::new(),
            models: &[],
            // Once the turn has ended, so that nothing typed is held behind it.
            drawn: vec![
                then("FIRST ANSWER\n", || {
                    vec![
                        line("/remember Never edit vendor/"),
                        line("/memory"),
                        line("again"),
                    ]
                }),
                then("SECOND ANSWER", || vec![Event::InputClosed]),
            ],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let block = memories_block(&[(1, fact)]);
    let told = format!("The developer saved memory #1 for this folder: {fact}");
    let told_later = format!("The developer saved memory #2 for this folder: {later}");
    // Saved before the session opened: in its block, with nothing to catch up on.
    assert_eq!(kept(&got("first")), [block.as_str(), "hello"]);
    // Saved after: told with the next message, which no block opens.
    let second = kept(&got("second"));
    assert_eq!(second.len(), 2, "{second:?}");
    assert!(
        second[0].contains(&format!("\n- {told_later}\n")),
        "{}",
        second[0]
    );
    assert!(!second[0].contains("memory #1"), "{}", second[0]);
    assert!(!second[0].contains(MEMORIES), "{}", second[0]);
    assert_eq!(second[1], "again");
    // The first agent is sent what it missed without a yes: what went first is said.
    let notes = format!(
        "Fake 1.0\n\
         ({told})\n\
         (this folder's memories #1 went first: /memory shows them)\n\
         FIRST ANSWER\n\
         ({told_later})\n\
         (Fake was sent "
    );
    assert!(drawn.starts_with(&notes), "{drawn}");
    assert!(
        drawn.ends_with(" characters to catch it up)\nSECOND ANSWER\n"),
        "{drawn}"
    );
    let saved = "(each agent here is told it with its next message, and each session that starts \
                 here opens with it)\n";
    let listed = format!(
        "Memories saved for this folder, newest first:\n\
         \x20 #2  {later}\n\
         \x20 #1  {fact}\n\
         Given in this chat, as each session opened:\n\
         \x20 Fake: #1\n\
         (/remember <fact> saves one; /memory retire <number> stops it being given)\n"
    );
    assert_eq!(
        hints,
        format!("{saved}(Fake has missed nothing)\n{saved}{listed}")
    );
    let rows = lines_of_record(&record);
    assert!(
        rows.contains(&json!({ "remembered": 1, "told": told })),
        "{record}"
    );
    assert!(
        rows.contains(&json!({ "remembered": 2, "told": told_later })),
        "{record}"
    );
    assert!(
        rows.contains(&json!({ "given": "Fake", "memories": [1], "text": block })),
        "{record}"
    );
    let work = checkout.work().to_string_lossy().into_owned();
    assert_eq!(
        memories_in(&checkout),
        [
            json!({ "memory": 1, "cwd": work, "fact": fact, "by": "developer", "chat": "one" }),
            json!({ "memory": 2, "cwd": work, "fact": later, "by": "developer", "chat": "one" }),
        ]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let file = std::fs::metadata(checkout.0.join("memories.jsonl")).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }

    // The chat reopened says what each of its sessions was given. Its new
    // session opens with the memories as they stand, shown with what it
    // missed, which does not tell it again of their saving.
    let mut writer = opening();
    writer.extend([
        keeping(&got("resumed")),
        chunk("RESUMED ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, redrawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/memory"), line("resumed")],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: vec![then("RESUMED ANSWER", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let both = memories_block(&[(2, later), (1, fact)]);
    let resumed = kept(&got("resumed"));
    assert_eq!(resumed.len(), 3, "{resumed:?}");
    assert_eq!(resumed[0], both);
    assert!(
        resumed[1].contains("\n- The developer, to Fake: again\n"),
        "{}",
        resumed[1]
    );
    assert!(!resumed[1].contains("saved memory"), "{}", resumed[1]);
    assert_eq!(resumed[2], "resumed");
    for line in [&told, &told_later] {
        assert!(redrawn.contains(&format!("\n({line})\n")), "{redrawn}");
    }
    assert_eq!(
        hints,
        format!(
            "(last handoff from fake to fake: the receiving agent answered; the message will \
             not be repeated)\n\
             {listed}\
             Fake would first be given the memories saved for this folder:\n\
             {}\
             Before your message, Fake would be sent this to catch it up:\n\
             {}\
             ? Send it to Fake? yes sends it with your message; no sends nothing\n",
            quoted(&both),
            quoted(&resumed[1]),
        )
    );

    // The next chat here opens its first session with them, and says so.
    let mut writer = opening();
    writer.extend([
        keeping(&got("next")),
        chunk("NEXT ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, _, _) = chat_running(
        &checkout,
        writer,
        vec![line("next")],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: vec![then("NEXT ANSWER", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: false,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(kept(&got("next")), [both.as_str(), "next"]);
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (this folder's memories #2 and #1 went first: /memory shows them)\n\
         NEXT ANSWER\n"
    );
}

// What should not be kept is refused, saying why, and what looks like a
// secret is never shown again; nothing is saved, and /memory says so.
// Without the CLI's configuration directory there is nowhere to keep one.
#[test]
fn remember_refuses_what_it_should_not_keep_and_says_why() {
    let checkout = Checkout::new();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let key = "sk-ant-api03-abcdefghijklmnop";
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![
            line("/remember"),
            line(&format!("/remember {}", "x".repeat(501))),
            line(&format!("/remember deploy with {key}")),
            line("/remember the DB password: hunter22"),
            line("/memory"),
            line("/memory retire 1"),
            line("/memory retire one"),
            line("/memory forget 1"),
            line(&format!("/remember {}", "y".repeat(500))),
            Event::InputClosed,
        ],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: Vec::new(),
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: false,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let usage = "Usage: /memory shows this folder's memories and what this chat's sessions were \
                 given; /memory retire <number> stops one being given\n";
    assert_eq!(
        hints,
        format!(
            "Usage: /remember <fact>: saved for this folder, and given to each agent that works \
             here\n\
             (not remembered: a memory holds at most 500 characters, and this has 501)\n\
             (not remembered: it looks as if it holds an API key or a token, by how it begins, \
             and a memory goes to every agent here)\n\
             (not remembered: it looks as if it holds a password or a key set to a value, and a \
             memory goes to every agent here)\n\
             No memories saved for this folder: /remember <fact> saves one, and each session \
             that starts here opens with it\n\
             (this folder holds no memory #1: /memory lists them)\n\
             {usage}{usage}\
             (each agent here is told it with its next message, and each session that starts \
             here opens with it)\n"
        )
    );
    let all = format!("{drawn}{hints}");
    assert!(!all.contains(key) && !all.contains("hunter22"), "{all}");
    // As long as a memory may be, it is kept; nothing refused was.
    let rows = memories_in(&checkout);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["fact"], "y".repeat(500));

    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_in(
        &Checkout::new(),
        steps,
        vec![
            typing("> ", "/remember a fact"),
            typing("> ", "/memory"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let nowhere = "(memories need the CLI's configuration directory, where they are kept)\n";
    assert_eq!(hints, format!("> {nowhere}> {nowhere}> "));
}

// A memory retired before a session opens is left out of the block it
// opens with, and is not told to it; one retired after is told to it with
// its next message. /memory lists it as retired.
#[test]
fn a_retired_memory_is_told_and_no_new_session_is_given_it() {
    let checkout = Checkout::new();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = opening();
    writer.extend([
        keeping(&got("first")),
        chunk("RETIRED ANSWER"),
        done(3, "end_turn"),
        keeping(&got("second")),
        chunk("TOLD ANSWER"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![
            line("/remember first fact"),
            line("/remember second fact"),
            line("/memory retire 1"),
            line("/memory retire #1"),
            line("/memory retire 7"),
            line("/memory"),
            line("go"),
        ],
        Running {
            runs: Vec::new(),
            models: &[],
            // Once the turn has ended, so that nothing typed is held behind it.
            drawn: vec![
                then("RETIRED ANSWER\n", || {
                    vec![line("/memory retire 2"), line("again")]
                }),
                then("TOLD ANSWER", || vec![Event::InputClosed]),
            ],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        kept(&got("first")),
        [memories_block(&[(2, "second fact")]).as_str(), "go"]
    );
    let retired = "The developer retired memory #1, which no longer holds: first fact";
    let retired_later = "The developer retired memory #2, which no longer holds: second fact";
    let second = kept(&got("second"));
    assert_eq!(second.len(), 2, "{second:?}");
    assert!(
        second[0].contains(&format!("\n- {retired_later}\n")),
        "{}",
        second[0]
    );
    assert!(!second[0].contains("memory #1"), "{}", second[0]);
    assert_eq!(second[1], "again");
    let notes = format!(
        "Fake 1.0\n\
         (The developer saved memory #1 for this folder: first fact)\n\
         (The developer saved memory #2 for this folder: second fact)\n\
         ({retired})\n\
         (this folder's memories #2 went first: /memory shows them)\n\
         RETIRED ANSWER\n\
         ({retired_later})\n\
         (Fake was sent "
    );
    assert!(drawn.starts_with(&notes), "{drawn}");
    assert!(
        drawn.ends_with(" characters to catch it up)\nTOLD ANSWER\n"),
        "{drawn}"
    );
    let saved = "(each agent here is told it with its next message, and each session that starts \
                 here opens with it)\n";
    let retiring = "(each agent here is told with its next message, and no session that starts \
                    here is given it)\n";
    assert_eq!(
        hints,
        format!(
            "{saved}{saved}{retiring}\
             (memory #1 was retired already)\n\
             (this folder holds no memory #7: /memory lists them)\n\
             Memories saved for this folder, newest first:\n\
             \x20 #2  second fact\n\
             Retired: #1\n\
             Given in this chat: none yet\n\
             (/remember <fact> saves one; /memory retire <number> stops it being given)\n\
             {retiring}"
        )
    );
    let rows = lines_of_record(&record);
    assert!(
        rows.contains(&json!({ "retired": 1, "told": retired })),
        "{record}"
    );
    assert!(
        rows.contains(&json!({ "retired": 2, "told": retired_later })),
        "{record}"
    );
    let work = checkout.work().to_string_lossy().into_owned();
    assert_eq!(
        memories_in(&checkout),
        [
            json!({ "memory": 1, "cwd": work, "fact": "first fact", "by": "developer",
                "chat": "one" }),
            json!({ "memory": 2, "cwd": work, "fact": "second fact", "by": "developer",
                "chat": "one" }),
            json!({ "memory": 1, "cwd": work, "retired": true }),
            json!({ "memory": 2, "cwd": work, "retired": true }),
        ]
    );
}

// A review's question opens with the folder's memories, shown before the
// person says yes; the reviewer receives them before the question.
#[test]
fn a_review_opens_with_the_folders_memories() {
    let block = memories_block(&[(1, "Reviews read the tests first")]);
    let mut reviewer = opening_offering(offering("small", &[("small", "Small")]));
    reviewer.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!(r#""text":"{}\n\ncheck it""#, block.replace('\n', r"\n")),
        ]),
        chunk("a finding"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints) = chat_with_a_reviewer(
        reviewer,
        vec![
            line("/remember Reviews read the tests first"),
            line("/ask reviewer check it"),
        ],
        [
            // Any ending, so that a question sent wrong fails at once.
            vec![("· review #1 · ", vec![line("/memory"), Event::InputClosed])],
            Vec::new(),
        ],
        &mut |asked| yes_then(asked, "s"),
        None,
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (The developer saved memory #1 for this folder: Reviews read the tests first)\n\
         [reviewer · Small · review #1 · finished]\n\
         \x20 | a finding\n"
    );
    assert!(
        hints.contains(&format!(
            "Question:\n\
             \x20 | check it\n\
             The reviewer would first be given the memories saved for this folder:\n{}\
             Start this review?\n",
            quoted(&block)
        )),
        "{hints}"
    );
    assert!(
        hints.ends_with(
            "Given in this chat, as each session opened:\n\
             \x20 review #1 · reviewer: #1\n\
             (/remember <fact> saves one; /memory retire <number> stops it being given)\n"
        ),
        "{hints}"
    );
}

// A run's task, and each of an evaluation's, opens with the folder's
// memories, shown before the person says yes: every run of an evaluation is
// given the same.
#[test]
fn runs_open_with_the_folders_memories() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let got = |name: &str| checkout.0.join(name);
    remembered(&checkout, &["Tests run with make check"]);
    let block = memories_block(&[(1, "Tests run with make check")]);
    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        keeping(&got("run")),
        chunk("RUN ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = add a line")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![then("(run #1 changed no file in its copy)\n", || {
                vec![line("/memory"), Event::InputClosed]
            })],
            // One saved once the person has been shown the run waits for the next session.
            beside: vec![then("Start this run?\n", || {
                saved_elsewhere(&checkout, 2);
                Vec::new()
            })],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(kept(&got("run")), [format!("{block}\n\nadd a line")]);
    assert!(
        hints.contains(&format!(
            "Task:\n\
             \x20 | add a line\n\
             Runner would first be given the memories saved for this folder:\n{}\
             Start this run?\n",
            quoted(&block)
        )),
        "{hints}"
    );
    assert!(
        hints.ends_with(
            "Memories saved for this folder, newest first:\n\
             \x20 #2  saved elsewhere\n\
             \x20 #1  Tests run with make check\n\
             Given in this chat, as each session opened:\n\
             \x20 run #1 · Runner: #1\n\
             (/remember <fact> saves one; /memory retire <number> stops it being given)\n"
        ),
        "{hints}"
    );

    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let got = |name: &str| checkout.0.join(name);
    remembered(&checkout, &["Tests run with make check"]);
    let mut small = opening_as("Runner", offering("small", &MODELS));
    small.extend([
        keeping(&got("small")),
        chunk("made it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut large = opening_as("Runner", offering("small", &MODELS));
    large.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"large""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("large", &MODELS) } })),
        keeping(&got("large")),
        chunk("left it"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval small,large = make it")],
        Running {
            runs: vec![small, large],
            models: &MODELS,
            drawn: vec![then("deletes its copy)\n", || vec![Event::InputClosed])],
            beside: vec![then("Start this evaluation?\n", || {
                saved_elsewhere(&checkout, 2);
                Vec::new()
            })],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    // Every run is given what the person was shown, the same for each.
    let task = format!("{block}\n\nmake it");
    assert_eq!(kept(&got("small")), [task.as_str()]);
    assert_eq!(kept(&got("large")), [task.as_str()]);
    assert!(
        hints.contains(&format!(
            "Tests: none: .telmoni/settings.json names no test command, so the runs are compared \
             without them\n\
             Each run would first be given the memories saved for this folder:\n{}\
             Start this evaluation?\n",
            quoted(&block)
        )),
        "{hints}"
    );
}

// A check in a chat sends its checker the folder's memories before its
// brief, as the person was shown, and each look's session opens with them,
// one saved in the chat among them and not told again in what was said;
// the working agent, told what was found, is not given them again.
#[test]
fn a_checks_looks_open_with_the_folders_memories() {
    let checkout = says_one();
    remembered(&checkout, &["a.txt holds one word"]);
    let block = memories_block(&[
        (2, "Fixes keep a.txt one line"),
        (1, "a.txt holds one word"),
    ]);
    let got = |name: &str| checkout.0.join(name);
    let mut writer = opening();
    writer.extend([
        keeping(&got("asked")),
        shell("printf 'two\\n' >a.txt"),
        chunk("It says two now."),
        done(3, "end_turn"),
        keeping(&got("fix")),
        shell("printf 'three\\n' >a.txt"),
        chunk("Right.\nFIXED 1: a.txt says three now\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line("/remember Fixes keep a.txt one line"), line(ASKED)],
        Checking {
            looks: vec![
                look(&got("first"), FOUND),
                look(&got("second"), "SETTLED 1: it says three\nCHECK: settled\n"),
            ],
            drawn: vec![then("each as settled)\n", || vec![Event::InputClosed])],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(kept(&got("asked")), [block.as_str(), ASKED]);
    assert_eq!(kept(&got("fix")), [TO_FIX]);
    let first = kept(&got("first"));
    assert_eq!(first.len(), 1);
    assert!(
        first[0].starts_with(&format!("{block}\n\n{CHECK_HEAD}")),
        "{}",
        first[0]
    );
    assert!(
        first[0].contains("\n- The developer, to Fake: "),
        "{}",
        first[0]
    );
    assert!(!first[0].contains("saved memory"), "{}", first[0]);
    // What the checker was sent is what the person was shown.
    let shown = hints
        .split_once("It is sent what follows, and no more of the chat:\n")
        .unwrap()
        .1
        .split_once("? Start this check?")
        .unwrap()
        .0;
    assert_eq!(shown, quoted(&first[0]));
    let second = kept(&got("second"));
    assert_eq!(second.len(), 1);
    assert!(
        second[0].starts_with(&format!("{block}\n\n{AGAIN_HEAD}")),
        "{}",
        second[0]
    );
}

// Outside a chat, a check's checker is sent the folder's memories before
// its brief, and what it is sent is what the person was shown.
#[test]
fn a_check_outside_a_chat_opens_with_the_folders_memories() {
    let checkout = says_two_uncommitted();
    remembered(&checkout, &["new.txt is read by nothing yet"]);
    let block = memories_block(&[(1, "new.txt is read by nothing yet")]);
    let sent = checkout.0.join("sent");
    let (ended, _, hints, started) = check_outside(
        &checkout,
        Outside::answering(look(&sent, "All of it holds.\nCHECK: none\n"), "yes"),
    );
    assert_eq!(ended.unwrap(), check::Outcome::Clean);
    assert_eq!(started, 1);
    let kept = kept(&sent);
    assert_eq!(kept.len(), 1);
    assert!(
        kept[0].starts_with(&format!("{block}\n\n{OUTSIDE_HEAD}")),
        "{}",
        kept[0]
    );
    assert_eq!(
        hints,
        format!(
            "{}(check · checker · starting)\n(check · checker · Small · working)\n",
            preview_outside(&kept[0])
        )
    );
}

// A new session that is sent what it missed only on a yes is shown the
// folder's memories with it, and is given them first, as shown: a memory
// saved before it joined is in them, and not told again in what it missed.
#[test]
fn a_hand_over_shows_the_memories_a_new_session_opens_with() {
    let block = memories_block(&[(1, "Other reviews, never writes")]);
    let escaped = block.replace('\n', r"\n");
    let mut first = opening();
    first.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!(r#""text":"{escaped}""#),
            r#""text":"hello""#,
        ]),
        chunk("FAKE ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!(r#""text":"{escaped}""#),
            r#""text":"review it""#,
        ]),
        // The memories go first, then what it missed, then the message.
        shell(&format!(
            r#"case "$line" in *'"text":"{escaped}"'*'(From Telmoni'*'"text":"review it"'*) ;; *) exit 12;; esac"#
        )),
        shell(r#"case "$line" in *'saved memory'*) exit 13;; esac"#),
        chunk("looks fine"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &Vec::new,
        recorded: true,
    };
    let (held, drawn, _, record) = chat_among(
        first,
        among,
        vec![line("/remember Other reviews, never writes"), line("hello")],
        // Once the turn has ended, so that nothing typed is held behind it.
        vec![(
            "FAKE ANSWER\n",
            vec![
                line("/brief other"),
                line("/other = review it"),
                line("yes"),
                Event::InputClosed,
            ],
        )],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    let (briefed, previewed) = drawn.split_once("(starting Other)\n").unwrap();
    let briefed = briefed
        .strip_prefix(
            "Fake 1.0\n\
             (The developer saved memory #1 for this folder: Other reviews, never writes)\n\
             (each agent here is told it with its next message, and each session that starts \
             here opens with it)\n\
             (this folder's memories #1 went first: /memory shows them)\n\
             FAKE ANSWER\n\
             Other would be sent:\n",
        )
        .unwrap_or_else(|| panic!("{drawn}"));
    let opens = format!(
        "Other would first be given the memories saved for this folder:\n\
         {}\
         Before your message, Other would be sent this to catch it up:\n",
        quoted(&block)
    );
    let previewed = previewed
        .strip_prefix(&opens)
        .and_then(|rest| rest.split_once("? Send it to Other?"))
        .unwrap_or_else(|| panic!("{drawn}"))
        .0;
    // What /brief showed before it joined is what it was then shown it would be sent.
    assert_eq!(briefed, previewed);
    assert!(previewed.starts_with("  | (From Telmoni"), "{drawn}");
    assert!(
        previewed.contains("\n  | - The developer, to Fake: hello\n"),
        "{drawn}"
    );
    assert!(!previewed.contains("saved memory"), "{drawn}");
    // Shown for the yes, the new session's memories are not said again once sent.
    assert_eq!(drawn.matches("went first").count(), 1, "{drawn}");
    let rows = lines_of_record(&record);
    for to in ["Fake", "Other"] {
        assert!(
            rows.contains(&json!({ "given": to, "memories": [1], "text": block })),
            "{record}"
        );
    }
}

// A hand-over cut off as it was sent, retried in the chat reopened, goes to
// a new session: it is shown the folder's memories with what was saved, and
// is given them first.
#[test]
fn a_retried_hand_over_opens_its_new_session_with_the_folders_memories() {
    let checkout = Checkout::new();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = opening();
    writer.extend([
        keeping(&got("first")),
        chunk("FIRST ANSWER"),
        done(3, "end_turn"),
        keeping(&got("second")),
        chunk("SECOND ANSWER"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    // Saved once the session has opened: the next message catches it up.
    let (held, _, _, record) = chat_running(
        &checkout,
        writer,
        vec![line("hello")],
        Running {
            runs: Vec::new(),
            models: &[],
            // Once the turn has ended, so that nothing typed is held behind it.
            drawn: vec![
                then("FIRST ANSWER\n", || {
                    vec![line("/remember Tests run with make check"), line("again")]
                }),
                then("SECOND ANSWER", || vec![Event::InputClosed]),
            ],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    // The chat ended as it was sending: what came after is lost.
    let lines: Vec<&str> = record.lines().collect();
    let sending = lines
        .iter()
        .position(|line| line.contains(r#""stage":"sending""#))
        .unwrap();
    let cut: String = lines[..=sending]
        .iter()
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(checkout.0.join("chats").join("one.jsonl"), cut).unwrap();

    let mut writer = opening();
    writer.extend([
        keeping(&got("retried")),
        chunk("RETRIED ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/retry")],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: vec![then("RETRIED ANSWER", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let block = memories_block(&[(1, "Tests run with make check")]);
    assert_eq!(kept(&got("first")), ["hello"]);
    let second = kept(&got("second"));
    assert_eq!(second.len(), 2, "{second:?}");
    assert!(!second[0].contains(MEMORIES), "{}", second[0]);
    // Its catch-up, built for the first session, goes as it was saved: it
    // tells of the memory the new session's block also holds.
    assert!(second[0].contains("saved memory #1"), "{}", second[0]);
    let retried = kept(&got("retried"));
    assert_eq!(retried, [block.as_str(), second[0].as_str(), "again"]);
    let start = format!(
        "(last handoff from fake to fake: delivery unknown. /retry previews a possible \
         duplicate and asks before sending)\n\
         fake would first be given the memories saved for this folder:\n\
         {}\
         Saved context:\n",
        quoted(&block)
    );
    assert!(hints.starts_with(&start), "{hints}");
    assert!(
        hints.ends_with(
            "Saved message:\n\
             \x20 | again\n\
             ? Send this to fake? yes sends it; no cancels the retry\n"
        ),
        "{hints}"
    );
    assert!(!drawn.contains("went first"), "{drawn}");
}

// Where the memories cannot be read or written, that is said, nothing is
// saved, and a session opens with none: the message still goes.
#[test]
fn memories_that_cannot_be_read_are_said_and_none_is_given() {
    let checkout = Checkout::new();
    std::fs::create_dir_all(checkout.0.join("memories.jsonl")).unwrap();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = opening();
    writer.extend([
        keeping(&got("first")),
        chunk("FIRST ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/remember a fact"), line("/memory"), line("hello")],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: vec![then("FIRST ANSWER", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: false,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(kept(&got("first")), ["hello"]);
    let (written, read) = hints.split_once('\n').unwrap();
    assert!(
        written.starts_with("(not remembered: the record of memories could not be written: "),
        "{hints}"
    );
    assert!(
        read.starts_with("(this folder's memories could not be read: "),
        "{hints}"
    );
    assert_eq!(hints.lines().count(), 2, "{hints}");
    let (opened, answered) = drawn.split_once("\nFIRST ANSWER").unwrap();
    assert!(
        opened
            .starts_with("Fake 1.0\n(this folder's memories could not be read, so none is given: "),
        "{drawn}"
    );
    assert_eq!(opened.lines().count(), 2, "{drawn}");
    assert_eq!(answered, "\n");
}
