//! An agent's process and its lines: stopping it, its children, and what it sends that is no message.

use super::*;

// Stopping an agent ends what it started too: a child it left running in
// its process group is gone when `stop` returns, so the FIFO it held reads
// as ended.
#[test]
fn stopping_an_agent_ends_what_it_started() {
    proves_stopped(|held_open| Step::HoldOpen(held_open.to_owned()));
}

/// A missing watcher must not leave a worker running without supervision.
#[test]
fn an_agent_cannot_start_with_a_missing_watcher() {
    let dir = scratch();
    let script = dir.join("agent");
    plant_agent(&script, &[Step::UntilInputCloses]);
    let started = Agent::start(&script, &[], &dir, Some(&dir.join("missing")), |_| {});
    let Err(error) = started else {
        panic!("started an unsupervised worker");
    };
    assert!(error.to_string().contains("watcher"), "{error}");
    std::fs::remove_dir_all(dir).unwrap();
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
    let (mut agent, events) = stand_in(&dir, &steps);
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
    let (mut agent, events) = stand_in(&dir, &[Step::Exit(0)]);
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

/// Only an accepted open's session is routed, not updates sent before it or for a refused open.
#[test]
fn v1_routes_only_the_session_that_opened_after_a_refusal() {
    let mut steps: Vec<_> = opening().into_iter().take(2).collect();
    steps.extend([
        chunk("before opening"),
        Step::Send(json!({"jsonrpc":"2.0","method":"auth/status_update",
            "params":{"state":"authenticated"}})),
        expect(r#""method":"session/new""#),
        chunk("refused session"),
        Step::Send(json!({"jsonrpc":"2.0","method":"auth/status_update",
            "params":{"state":"unknown"}})),
        expect(r#""method":"auth/status""#),
        Step::Send(json!({"jsonrpc":"2.0","id":3,"result":{"state":"unknown"}})),
        Step::Send(json!({"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"busy"}})),
        expect(r#""method":"session/new""#),
        chunk("accepted session"),
        Step::Send(json!({"jsonrpc":"2.0","id":4,"result":{"sessionId":"s1"}})),
        prompt("right session"),
        expect_all(&[r#""method":"session/cancel""#, r#""sessionId":"s1""#]),
        done(5, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let dir = scratch();
    let (mut agent, events) = stand_in(&dir, &steps);
    let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
    agent.request(acp::initialize()).unwrap();
    assert!(matches!(
        next(),
        Incoming::Response {
            result: Ok(acp::Answer::Started(_)),
            ..
        }
    ));
    assert!(matches!(next(), Incoming::SignIn(_)));
    let opening = agent.request(acp::new_session(&dir)).unwrap();
    assert!(matches!(next(), Incoming::SignIn(_)));
    let queued = agent.request(acp::prompt("s1", ["queued"])).unwrap();
    let status = agent
        .request(acp::protocol::ClientRequest::AuthStatusRequest(
            acp::protocol::AuthStatusRequest::new(),
        ))
        .unwrap();
    let mut replies = std::collections::HashMap::new();
    for _ in 0..3 {
        let event = next();
        let Incoming::Response { id, result } = event else {
            panic!("expected a reply, got {event:?}")
        };
        assert!(replies.insert(id, result).is_none());
    }
    assert!(matches!(
        replies.remove(&status),
        Some(Ok(acp::Answer::SignIn(_)))
    ));
    for id in [opening, queued] {
        assert!(matches!(replies.remove(&id), Some(Err(why)) if why.message == "busy"));
    }
    agent.request(acp::new_session(&dir)).unwrap();
    let Incoming::Update(update) = next() else {
        panic!("expected the accepted session's update")
    };
    assert!(
        matches!(*update, acp::protocol::SessionUpdate::AgentMessageChunk(chunk)
        if matches!(&chunk.content, acp::protocol::ContentBlock::Text(text) if text.text == "accepted session"))
    );
    assert!(matches!(
        next(),
        Incoming::Response {
            result: Ok(acp::Answer::Opened(_)),
            ..
        }
    ));

    agent.notify(acp::cancel("elsewhere")).unwrap();
    let wrong = agent
        .request(acp::prompt("elsewhere", ["wrong session"]))
        .unwrap();
    assert!(
        matches!(next(), Incoming::Response { id, result: Err(why) } if id == wrong && why.code == -32602)
    );
    let right = agent.request(acp::prompt("s1", ["right session"])).unwrap();
    let competing = agent.request(acp::new_session(&dir)).unwrap();
    assert!(
        matches!(next(), Incoming::Response { id, result: Err(why) } if id == competing && why.code == -32600)
    );
    agent.notify(acp::cancel("s1")).unwrap();
    assert!(
        matches!(next(), Incoming::Response { id, result: Ok(acp::Answer::Turn(_)) } if id == right)
    );
    agent.stop();
    std::fs::remove_dir_all(dir).unwrap();
}

/// A late reply to an earlier open keeps the latest session, whose asks no old ticket answers.
#[test]
fn a_late_v1_open_cannot_replace_the_latest_session() {
    let mut steps = opening();
    let progress = |text| {
        Step::Send(json!({"jsonrpc":"2.0","method":"session/update",
        "params":{"sessionId":"latest","update":{"sessionUpdate":"agent_message_chunk",
        "content":{"type":"text","text":text}}}}))
    };
    let ask = |session| {
        Step::Send(
            json!({"jsonrpc":"2.0","id":"reuse","method":"session/request_permission",
        "params":{"sessionId":session,"toolCall":{"toolCallId":"build","title":"Build"},
        "options":[{"optionId":"yes","kind":"allow_once","name":"Yes"}]}}),
        )
    };
    steps.extend([
        prompt("first"),
        ask("s1"),
        answered("reuse", "selected", Some("yes")),
        done(3, "end_turn"),
        expect(r#""method":"session/new""#),
        Step::Send(json!({"jsonrpc":"2.0","method":"auth/status_update",
            "params":{"state":"authenticated"}})),
        expect(r#""method":"session/new""#),
        progress("opening"),
        Step::Send(json!({"jsonrpc":"2.0","id":5,"result":{"sessionId":"latest"}})),
        Step::Send(json!({"jsonrpc":"2.0","id":4,"result":{"sessionId":"earlier"}})),
        expect_all(&[r#""method":"session/prompt""#, r#""sessionId":"latest""#]),
        ask("latest"),
        answered("reuse", "selected", Some("yes")),
        progress("working"),
        done(6, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let dir = scratch();
    let (mut agent, events) = stand_in(&dir, &steps);
    let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
    let opened = |id, session: &str| {
        assert!(
            matches!(next(), Incoming::Response { id: who, result: Ok(acp::Answer::Opened(reply)) }
            if id == who && reply.session_id.0.as_ref() == session)
        );
    };
    agent.request(acp::initialize()).unwrap();
    assert!(matches!(
        next(),
        Incoming::Response {
            result: Ok(acp::Answer::Started(_)),
            ..
        }
    ));
    let ticket = || match next() {
        Incoming::Permission { id, .. } => id,
        other => panic!("expected a permission, got {other:?}"),
    };
    opened(agent.request(acp::new_session(&dir)).unwrap(), "s1");
    let first = agent.request(acp::prompt("s1", ["first"])).unwrap();
    let first_ticket = ticket();
    agent.respond(&first_ticket, acp::selected("yes")).unwrap();
    assert!(
        matches!(next(), Incoming::Response { id, result: Ok(acp::Answer::Turn(_)) } if id == first)
    );
    let earlier = agent.request(acp::new_session(&dir)).unwrap();
    assert!(matches!(next(), Incoming::SignIn(_)));
    let latest = agent.request(acp::new_session(&dir)).unwrap();
    assert!(matches!(next(), Incoming::Update(_)));
    opened(latest, "latest");
    opened(earlier, "earlier");
    let prompt = agent.request(acp::prompt("latest", ["go"])).unwrap();
    let second_ticket = ticket();
    assert_ne!(first_ticket, second_ticket);
    agent.respond(&first_ticket, acp::cancelled()).unwrap();
    agent.respond(&second_ticket, acp::selected("yes")).unwrap();
    assert!(matches!(next(), Incoming::Update(_)));
    assert!(
        matches!(next(), Incoming::Response { id, result: Ok(acp::Answer::Turn(_)) } if id == prompt)
    );
    agent.stop();
    std::fs::remove_dir_all(dir).unwrap();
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
    let Step::Send(message) = chunk("bad") else {
        unreachable!();
    };
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell(r"printf '\377\376\n'"),
        shell(&format!("printf '{message}\\n'").replace("bad", r"bad\377")),
        chunk("fine"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(steps, vec![line("go"), Event::InputClosed], vec![]);
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\nfine\n");
}

/// A line break between commands must remain visible when the user approves them.
#[test]
fn a_permission_request_shows_command_boundaries() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        update(
            "tool_call",
            json!({"toolCallId":"t9","kind":"execute","title":"Terminal",
                "rawInput":{"command":"printf one\nprintf\ttwo"}}),
        ),
        permission("p", "Terminal"),
        answered("p", "selected", Some("reject")),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![("3) Reject\n", vec![line("no"), Event::InputClosed])],
    );
    held.unwrap();
    assert_eq!(
        drawn.matches(r"printf one\nprintf\ttwo").count(),
        2,
        "{drawn}"
    );
}

/// A broken write must end the connection even while the agent keeps stdout open.
#[test]
fn an_agent_that_only_closes_its_input_is_noticed_on_the_next_write() {
    let dir = scratch();
    let wait = dir.join("wait");
    support::fifo(&wait);
    let mut steps = opening();
    let opened = steps.pop().unwrap();
    steps.extend([
        shell("exec 0<&-"),
        opened,
        shell(&format!("read -r line <'{}'", wait.display())),
    ]);
    let (mut agent, events) = stand_in(&dir, &steps);
    let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
    for request in [acp::initialize(), acp::new_session(&dir)] {
        let sent = agent.request(request).unwrap();
        assert!(matches!(next(), Incoming::Response { id, result: Ok(_) } if id == sent));
    }
    agent.request(acp::prompt("s1", ["go"])).unwrap();
    assert_eq!(next(), Incoming::Closed);
    agent.stop();
    std::fs::remove_dir_all(dir).unwrap();
}

/// A permission may be the only update identifying a file read.
#[test]
fn a_read_identified_by_its_permission_keeps_the_contents_off_screen() {
    let Step::Send(mut request) = permission("p", "Read file") else {
        unreachable!();
    };
    request["params"]["toolCall"]["kind"] = json!("read");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        update("tool_call", json!({"toolCallId":"t9","title":"Read file"})),
        Step::Send(request),
        answered("p", "selected", Some("allow")),
        update(
            "tool_call_update",
            json!({"toolCallId":"t9","status":"completed","rawOutput":"private text"}),
        ),
        chunk("done"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("3) Reject\n", vec![line("yes")]),
            ("done", vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert!(drawn.contains("? Read file"), "{drawn}");
    assert!(!drawn.contains("private text"), "{drawn}");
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

/// A finished prompt cannot leave the agent waiting for a reply before the next prompt.
#[test]
fn v1_cancels_an_unanswered_permission_before_the_next_prompt() {
    let mut steps = opening();
    steps.extend([
        prompt("first"),
        permission("p", "Build"),
        done(3, "end_turn"),
        answered("p", "cancelled", None),
        prompt("again"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let dir = scratch();
    let (mut agent, events) = stand_in(&dir, &steps);
    let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
    for request in [acp::initialize(), acp::new_session(&dir)] {
        let sent = agent.request(request).unwrap();
        assert!(matches!(next(), Incoming::Response { id, result: Ok(_) } if id == sent));
    }
    for text in ["first", "again"] {
        let sent = agent.request(acp::prompt("s1", [text])).unwrap();
        if text == "first" {
            assert!(matches!(next(), Incoming::Permission { .. }));
        }
        let event = next();
        assert!(
            matches!(event, Incoming::Response { id, result: Ok(_) } if id == sent),
            "{event:?}"
        );
    }
    agent.stop();
    std::fs::remove_dir_all(dir).unwrap();
}

/// A null input clears the command whether it arrives before the question or with it.
#[test]
fn a_permission_request_respects_an_explicit_input_clear() {
    for cleared_before in [false, true] {
        let mut steps = opening();
        let Step::Send(mut request) = permission("p", "Write notes.txt") else {
            unreachable!();
        };
        let tool = &mut request["params"]["toolCall"];
        steps.extend([
            prompt("go"),
            update(
                "tool_call",
                json!({ "toolCallId": tool["toolCallId"], "kind": "execute", "title": "Terminal",
                    "status": "pending", "rawInput": { "command": "previous" } }),
            ),
        ]);
        if cleared_before {
            steps.push(update(
                "tool_call_update",
                json!({ "toolCallId": tool["toolCallId"], "rawInput": null }),
            ));
        } else {
            tool["rawInput"] = json!(null);
        }
        steps.extend([
            Step::Send(request),
            answered("p", "selected", Some("reject")),
            permission("retry", "Write notes.txt"),
            done(3, "end_turn"),
            answered("retry", "cancelled", None),
            chunk("done"),
            Step::UntilInputCloses,
        ]);
        let (held, drawn) = chat(
            steps,
            vec![line("go")],
            vec![
                ("3) Reject\n", vec![line("n")]),
                ("done", vec![Event::InputClosed]),
            ],
        );
        held.unwrap();
        assert!(drawn.contains("$ previous\n? Write notes.txt\n"), "{drawn}");
        assert_eq!(drawn.matches("? Write notes.txt\n").count(), 2, "{drawn}");
    }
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
