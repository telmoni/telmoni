//! An agent's process and its lines: stopping it, its children, and what it sends that is no message.

use super::*;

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

/// A child that exits before negotiation closes once and refuses the first request.
#[test]
fn an_agent_that_exits_before_initialize_refuses_further_sends() {
    let dir = scratch();
    let script = dir.join("agent");
    plant_agent(&script, &[Step::Exit(0)]);
    let (sender, events) = channel();
    let mut agent = Agent::start(&script, &[], &dir, None, move |event| {
        let _ = sender.send(event);
    })
    .unwrap();
    let wait = Duration::from_secs(5);
    assert_eq!(events.recv_timeout(wait).unwrap(), Incoming::Closed);
    assert_eq!(
        agent.request(acp::initialize()).unwrap_err().to_string(),
        "the agent has stopped"
    );
    agent.stop();
    assert_eq!(
        events.recv_timeout(wait),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    );
    let _ = std::fs::remove_dir_all(dir);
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
