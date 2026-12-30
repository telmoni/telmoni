//! Telling an agent to stop. The word reaches the agent at work, in its own
//! session, whenever it comes: before the agent has taken the message, while
//! it works, while the chat waits to see whether it has begun, and as either
//! of them goes. What the agent had asked ends once, and what is told and kept
//! of the turn is how it ended.

use std::path::Path;

use serde_json::Value;

use super::*;

/// How many of the messages kept in `file` are the word to stop, each for the
/// session `session`.
fn stops(file: &Path, session: &str) -> usize {
    let kept = support::kept(file);
    let stops = kept
        .iter()
        .filter(|message| message["method"] == "session/cancel");
    stops
        .inspect(|stop| assert_eq!(stop["params"]["sessionId"], session, "{stop}"))
        .count()
}

/// The outcomes an agent was given for its request `id`, by what is kept in
/// `file`.
fn outcomes(file: &Path, id: &str) -> Vec<Value> {
    let kept = support::kept(file);
    let its = kept
        .iter()
        .filter(|message| message["id"] == id && message.get("method").is_none());
    its.map(|answer| answer["result"]["outcome"]["outcome"].clone())
        .collect()
}

/// How many of the events of `told` end with `said`.
pub(super) fn times(told: &Held, said: &str) -> usize {
    told.events
        .iter()
        .filter(|line| line.ends_with(said))
        .count()
}

/// Holds a recorded chat with a stand-in playing `steps`, as [`telling`] does:
/// `acts` is given each thing as it is told, and the way to send the chat
/// something then.
pub(super) fn telling_with(
    steps: Vec<Step>,
    typed: Vec<Event>,
    cues: Vec<(&'static str, Vec<Event>)>,
    acts: &mut dyn FnMut(&Source, &AgentEvent, &Sender<Event>),
) -> Held {
    let among = Among {
        seconds: Vec::new(),
        others: &Vec::new,
        recorded: true,
    };
    let mut events = Vec::new();
    let (held, drawn, _, record) = chat_reporting(
        steps,
        among,
        typed,
        cues,
        None,
        None,
        &mut |source, event, sender| {
            events.push(support::told::told(source, event));
            acts(source, event, sender);
        },
    );
    Held {
        held,
        events,
        drawn,
        record,
    }
}

// ⚠ The word to stop goes to the agent whose turn it is, for the session that
// turn is in: an agent that rests in the same chat is told nothing, and is
// not answered what the other had asked.
#[test]
fn a_stop_goes_to_the_agent_at_work_in_its_own_session() {
    for v2 in [false, true] {
        let dir = scratch();
        let (of_fake, of_other) = (dir.join("fake"), dir.join("other"));
        let fake = keeping(&of_fake, opening(), 1);
        let mut other = vec![Step::Keep(of_other.clone())];
        other.extend(if v2 {
            opening_v2("Other")
        } else {
            opening_as("Other", Value::Null)
        });
        // Its session has an id of its own.
        other.pop();
        other.push(Step::Send(
            json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "o1" } }),
        ));
        other.push(expect_all(&[
            r#""method":"session/prompt""#,
            r#""sessionId":"o1""#,
            r#""text":"hi""#,
        ]));
        if v2 {
            other.extend([taken(3, "u1"), within("o1", state("running", None))]);
        }
        let does = json!({ "title": "Do", "status": "in_progress" });
        let write = json!({ "toolCallId": "t2", "title": "Write", "kind": "edit" });
        other.extend([
            within("o1", tells_call(v2, true, "t1", does)),
            within("o1", asks_in(v2, "p1", write)),
            expect_all(&[r#""method":"session/cancel""#, r#""sessionId":"o1""#]),
            answered("p1", "cancelled", None),
        ]);
        other.push(if v2 {
            within("o1", state("idle", Some("cancelled")))
        } else {
            done(3, "cancelled")
        });
        other.push(Step::UntilInputCloses);
        let typed = vec![line("go"), line("/other = hi"), line("yes")];
        let cues = vec![
            ("2) Reject\n", vec![Event::Interrupt]),
            ("(stopped)\n", vec![Event::InputClosed]),
        ];
        let told = telling_among(fake, vec![("other-acp", "Other", other)], typed, cues);
        told.held.as_ref().unwrap();
        let all = || format!("v2 {v2}: {}\n{:#?}", told.drawn, told.events);
        assert_eq!(stops(&of_other, "o1"), 1, "{}", all());
        assert_eq!(outcomes(&of_other, "p1"), ["cancelled"], "{}", all());
        assert_eq!(stops(&of_fake, "s1"), 0, "{}", all());
        assert_eq!(outcomes(&of_fake, "p1"), [] as [Value; 0], "{}", all());
        assert_eq!(times(&told, r#"other-acp o1 2: ends "p1" cancelled"#), 1);
        assert_eq!(
            times(&told, "other-acp o1 2: end cancelled"),
            1,
            "{}",
            all()
        );
        assert_eq!(times(&told, ": end end_turn"), 1, "{}", all());
        let stopped = answers_of(&told.record, "stopped");
        assert_eq!(stopped, ["end_turn", "cancelled"], "{}", all());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

// Each thing an agent asked is over once as its turn is stopped, however many
// stand: the one shown, the ones behind it, and one of an agent it started.
// ⚠ That its agent takes one back after that, or that the person answers it,
// ends nothing twice, and the answer is no message to anyone.
#[test]
fn each_question_open_as_a_turn_is_stopped_ends_once() {
    for v2 in [false, true] {
        let dir = scratch();
        let kept = dir.join("kept");
        let mut steps = vec![Step::Keep(kept.clone())];
        steps.extend(begun(v2));
        let write = json!({ "toolCallId": "t1", "title": "Write", "kind": "edit" });
        let run = json!({ "toolCallId": "t2", "title": "Run" });
        steps.extend([asks_in(v2, "p1", write), asks_in(v2, "p2", run)]);
        let mut open = vec!["p1", "p2"];
        if v2 {
            let helper = json!({ "title": "Helper", "state": { "state": "running" } });
            let fetch = json!({ "toolCallId": "t1", "title": "Fetch" });
            steps.extend([
                started("s2", helper),
                within("s2", asks_in(true, "p3", fetch)),
            ]);
            open.push("p3");
        }
        steps.push(expect_all(&[
            r#""method":"session/cancel""#,
            r#""sessionId":"s1""#,
        ]));
        steps.extend(open.iter().map(|_| expect(r#""outcome":"cancelled""#)));
        steps.extend([
            takes_back("p1"),
            over(v2, 3, "cancelled"),
            Step::UntilInputCloses,
        ]);
        let cues = vec![("(stopped)\n", vec![line("y"), Event::InputClosed])];
        // ⚠ Pressed once the last of them has come: an interrupt is taken
        // ahead of what came before it.
        let last = format!("asks {:?} ", open[open.len() - 1]);
        let told = telling_with(
            steps,
            vec![line("go")],
            cues,
            &mut |source, event, sender| {
                let said = support::told::told(source, event);
                if said.contains(&last) {
                    let _ = sender.send(Event::Interrupt);
                }
            },
        );
        told.held.as_ref().unwrap();
        let all = || format!("v2 {v2}: {}\n{:#?}", told.drawn, told.events);
        for id in &open {
            let ended = format!(r#": ends "{id}" cancelled"#);
            assert_eq!(times(&told, &ended), 1, "{id}: {}", all());
            let ends = told
                .events
                .iter()
                .filter(|line| line.contains(&format!(r#": ends "{id}""#)));
            assert_eq!(ends.count(), 1, "{id}: {}", all());
            assert_eq!(outcomes(&kept, id), ["cancelled"], "{id}: {}", all());
        }
        assert_eq!(times(&told, "fake s1 1: end cancelled"), 1, "{}", all());
        assert_eq!(stops(&kept, "s1"), 1, "{}", all());
        // The answer typed behind the stop went to no agent.
        assert_eq!(support::prompts(&kept).len(), 1, "{}", all());
        assert_eq!(answers_of(&told.record, "stopped"), ["cancelled"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

// Stopped before it has taken the message, a v2 agent answers that it was not
// taken: the turn is told and kept as stopped, what the agent had asked by
// then ends once, and the next message is a turn of its own.
#[test]
fn a_v2_agent_stopped_before_it_takes_a_message_ends_what_it_asked_once() {
    let dir = scratch();
    let kept = dir.join("kept");
    let mut steps = vec![Step::Keep(kept.clone())];
    steps.extend(opening_v2("Fake"));
    let write = json!({ "toolCallId": "t1", "title": "Write", "kind": "edit" });
    steps.extend([
        prompt("go"),
        state("running", None),
        asks_in(true, "p1", write),
        expect_all(&[r#""method":"session/cancel""#, r#""sessionId":"s1""#]),
        answered("p1", "cancelled", None),
        refused(3, -32800, "Request cancelled"),
        state("idle", Some("cancelled")),
    ]);
    steps.extend(turn_v2(4, "next", "again"));
    steps.push(Step::UntilInputCloses);
    let cues = vec![
        ("2) Reject\n", vec![Event::Interrupt]),
        ("(stopped)\n", vec![line("next"), Event::InputClosed]),
    ];
    let told = telling(steps, vec![line("go")], cues);
    told.held.as_ref().unwrap();
    let all = || format!("{}\n{:#?}", told.drawn, told.events);
    assert_eq!(
        told.only(&["ends", "end", "failed", "text"]),
        [
            r#"ends "p1" cancelled"#,
            "end cancelled",
            r#"text a4 + ["again"]"#,
            "end end_turn",
        ],
        "{}",
        all()
    );
    assert_eq!(stops(&kept, "s1"), 1, "{}", all());
    assert_eq!(outcomes(&kept, "p1"), ["cancelled"], "{}", all());
    assert_eq!(
        answers_of(&told.record, "stopped"),
        ["cancelled", "end_turn"]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// A chat in which the person presses to stop, or with `types` it types the
/// word for that at a terminal, while the chat waits to see whether Fake, a v2
/// agent, has begun on the message "two": its session, at work on something of
/// its own as that was sent, rests with nothing said. With `asks`, a question
/// of the agent's stands by then; and it `goes_on` to work on the message once
/// it was told to stop. The chat, and what Fake was sent.
fn stopped_as_it_rests(types: bool, asks: bool, goes_on: bool) -> (Held, Vec<Value>, usize) {
    stopped_as_it_rests_then(types, asks, goes_on, false)
}

/// The same, where it goes on to work on the message only `late`: once the
/// chat has stopped waiting for it, and the turn is over.
fn stopped_as_it_rests_then(
    types: bool,
    asks: bool,
    goes_on: bool,
    late: bool,
) -> (Held, Vec<Value>, usize) {
    let dir = scratch();
    let kept = dir.join("kept");
    let told_again = dir.join("told-again");
    let mut steps = vec![Step::Keep(kept.clone())];
    steps.extend(begun(true));
    let stands = json!({ "messageId": "u2", "content": [{ "type": "text", "text": "two" }] });
    steps.extend([
        says("a1", "one"),
        state("idle", Some("end_turn")),
        state("running", None),
        says("b", "at work\n"),
        prompt("two"),
        taken(4, "u2"),
        update("user_message", stands),
    ]);
    if asks {
        let write = json!({ "toolCallId": "t1", "title": "Write", "kind": "edit" });
        steps.push(asks_in(true, "p1", write));
    }
    steps.extend([
        // ⚠ The person presses to stop a moment behind this: the rest that
        // comes with it has been taken by then.
        update("usage_update", json!({ "used": 10, "size": 100 })),
        state("idle", Some("end_turn")),
        expect_all(&[r#""method":"session/cancel""#, r#""sessionId":"s1""#]),
    ]);
    if asks {
        steps.push(answered("p1", "cancelled", None));
    }
    if goes_on {
        if late {
            steps.push(shell("/bin/sleep 1.6"));
        }
        steps.extend([
            state("running", None),
            says("a2", "late"),
            expect_all(&[r#""method":"session/cancel""#, r#""sessionId":"s1""#]),
            state("idle", Some("cancelled")),
            shell(&format!(": >'{}'", told_again.display())),
        ]);
    }
    steps.push(Step::UntilInputCloses);
    let cues = vec![("at work\n", vec![line("two")])];
    let told = telling_with(
        steps,
        vec![line("go")],
        cues,
        &mut |source, event, sender| {
            let second = source.turn == Some(2);
            match event {
                AgentEvent::Usage(Usage::Context(_)) if second => {
                    let sender = sender.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(400));
                        let _ = sender.send(if types {
                            Event::Typed("/stop".to_owned(), Instant::now())
                        } else {
                            Event::Interrupt
                        });
                    });
                }
                AgentEvent::TurnEnded(_) if second && late => {
                    // The chat goes on until the agent was told again.
                    let (sender, told_again) = (sender.clone(), told_again.clone());
                    std::thread::spawn(move || {
                        for _ in 0..500 {
                            if told_again.exists() {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        let _ = sender.send(Event::InputClosed);
                    });
                }
                AgentEvent::TurnEnded(_) if second => {
                    let _ = sender.send(Event::InputClosed);
                }
                _ => {}
            }
        },
    );
    let sent = support::kept(&kept);
    let stopped = stops(&kept, "s1");
    std::fs::remove_dir_all(dir).unwrap();
    (told, sent, stopped)
}

// ⚠ A v2 agent's session can rest before the agent has begun on a message it
// has taken, so the chat waits a moment for it to begin. Pressed to stop in
// that moment, the person stops the turn like any other: the agent is told to
// stop, what it had asked ends once, and the turn is told and kept as stopped,
// not as one that ended by itself.
#[test]
fn an_interrupt_while_a_v2_agent_may_yet_begin_stops_its_turn() {
    for asks in [false, true] {
        let (told, sent, stopped) = stopped_as_it_rests(false, asks, false);
        let all = || format!("asks {asks}: {}\n{:#?}", told.drawn, told.events);
        told.held.as_ref().unwrap_or_else(|_| panic!("{}", all()));
        assert_eq!(stopped, 1, "{}", all());
        assert_eq!(times(&told, "fake s1 2: end cancelled"), 1, "{}", all());
        assert_eq!(times(&told, ": end end_turn"), 1, "{}", all());
        let stopped = answers_of(&told.record, "stopped");
        assert_eq!(stopped, ["end_turn", "cancelled"], "{}", all());
        let said = "(stopping this turn; interrupt again to end the chat)\n";
        assert!(told.drawn.contains(said), "{}", all());
        assert!(told.drawn.ends_with("(stopped)\n"), "{}", all());
        let answers = sent
            .iter()
            .filter(|message| message["id"] == "p1")
            .map(|answer| answer["result"]["outcome"]["outcome"].clone());
        let answers: Vec<Value> = answers.collect();
        if asks {
            assert_eq!(answers, ["cancelled"], "{}", all());
            assert_eq!(times(&told, r#"fake s1 2: ends "p1" cancelled"#), 1);
        } else {
            assert_eq!(answers, [] as [Value; 0], "{}", all());
        }
    }
}

// ⚠ Typed at a terminal in a turn, the word to stop is what pressing to stop
// is, in that moment too: kept for when the wait is over, it would find the
// turn ended by itself, and be taken to be about work in the background.
#[test]
fn the_word_to_stop_typed_while_a_v2_agent_may_yet_begin_stops_its_turn() {
    for goes_on in [false, true] {
        let (told, _, stopped) = stopped_as_it_rests(true, false, goes_on);
        let all = || format!("goes on {goes_on}: {}\n{:#?}", told.drawn, told.events);
        told.held.as_ref().unwrap_or_else(|_| panic!("{}", all()));
        // Told once as it rested, and again where it then went to work.
        assert_eq!(stopped, 1 + usize::from(goes_on), "{}", all());
        assert_eq!(times(&told, "fake s1 2: end cancelled"), 1, "{}", all());
        assert_eq!(times(&told, ": end end_turn"), 1, "{}", all());
        let stopped = answers_of(&told.record, "stopped");
        assert_eq!(stopped, ["end_turn", "cancelled"], "{}", all());
        let said = "(stopping this turn; interrupt again to end the chat)\n";
        assert!(told.drawn.contains(said), "{}", all());
        assert!(told.drawn.ends_with("(stopped)\n"), "{}", all());
    }
}

// ⚠ By the protocol an agent that is told to stop while it rests has nothing
// to stop, and need not say more. Where it then goes to work on the message
// that was stopped, it is told again, and what it said by then is kept with a
// turn that was stopped.
#[test]
fn a_v2_agent_told_to_stop_as_it_rested_is_told_again_as_it_goes_to_work() {
    let (told, _, stopped) = stopped_as_it_rests(false, false, true);
    let all = || format!("{}\n{:#?}", told.drawn, told.events);
    told.held.as_ref().unwrap_or_else(|_| panic!("{}", all()));
    assert_eq!(stopped, 2, "{}", all());
    let late = r#"fake s1 2: text a2 + ["late"]"#;
    let at = |said: &str| told.events.iter().position(|line| line == said);
    let (late, ends) = (at(late), at("fake s1 2: end cancelled"));
    assert!(late.is_some() && late < ends, "{}", all());
    assert_eq!(
        answers_of(&told.record, "text"),
        ["one", "late"],
        "{}",
        all()
    );
    let stopped = answers_of(&told.record, "stopped");
    assert_eq!(stopped, ["end_turn", "cancelled"], "{}", all());
    assert!(told.drawn.ends_with("late\n(stopped)\n"), "{}", all());
}

// ⚠ The same where it goes to work on that message only once the chat has
// stopped waiting for it, and the turn is over: it is told again then, once,
// and the person is told so. The turn stays one that was stopped.
#[test]
fn a_v2_agent_that_begins_on_a_stopped_message_after_its_turn_is_told_again() {
    let (told, _, stopped) = stopped_as_it_rests_then(false, false, true, true);
    let all = || format!("{}\n{:#?}", told.drawn, told.events);
    told.held.as_ref().unwrap_or_else(|_| panic!("{}", all()));
    assert_eq!(stopped, 2, "{}", all());
    assert_eq!(times(&told, "fake s1 2: end cancelled"), 1, "{}", all());
    let stopped = answers_of(&told.record, "stopped");
    assert_eq!(stopped, ["end_turn", "cancelled"], "{}", all());
    let again = "(Fake went to work on the message that was stopped: it is told to stop again)\n";
    assert_eq!(told.drawn.matches(again).count(), 1, "{}", all());
}

/// The last that `told` says of each call: whose it is, and all of it.
pub(super) fn last_of_each_call(told: &Held) -> BTreeMap<(String, String), String> {
    let mut last = BTreeMap::new();
    for line in &told.events {
        let (whose, said) = line.split_once(": ").unwrap();
        let call = said
            .strip_prefix("call again ")
            .or_else(|| said.strip_prefix("call "));
        if let Some(call) = call {
            let session = whose.split(' ').nth(1).unwrap().to_owned();
            let id = call.split(' ').next().unwrap().to_owned();
            last.insert((session, id), call.to_owned());
        }
    }
    last
}

// ⚠ A command can go on printing behind the end of its call: its agent says
// so of one that is done. Once the agent is gone, or the chat is, nothing
// prints any more: each such call is told once more as it stands, and no
// longer as one of which more may come. The same for one of an agent that
// this one started.
#[test]
fn what_an_agent_left_printing_prints_no_more_once_it_is_gone() {
    let run = |shows: Option<&str>| {
        let mut run = json!({ "title": "Run", "kind": "execute", "status": "in_progress",
            "rawInput": { "command": "make" } });
        if let Some(terminal) = shows {
            run["content"] = json!([{ "type": "terminal", "terminalId": terminal }]);
        }
        run
    };
    let piece = |text: &str| {
        update(
            "tool_call_update",
            json!({ "toolCallId": "t1", "_meta": { "terminal_output_delta": { "data": text } } }),
        )
    };
    for v2 in [false, true] {
        for gone in [false, true] {
            let mut steps = begun(v2);
            let done = json!({ "status": "completed" });
            if v2 {
                let helper = json!({ "title": "Helper", "state": { "state": "running" } });
                let listed = |id: &str| json!([{ "type": "terminal", "terminalId": id }]);
                steps.extend([
                    tells_call(true, true, "t1", run(Some("x"))),
                    prints_on("x", "one\n"),
                    tells_call(true, false, "t1", done.clone()),
                    prints_on("x", "two\n"),
                    started("s2", helper),
                    within("s2", state("running", None)),
                    within("s2", tells_call(true, true, "t1", run(Some("y")))),
                    within("s2", tells_call(true, false, "t1", done)),
                    within("s2", prints_on("y", "its own\n")),
                    within("s2", state_beside("idle", listed("y"))),
                    says("m", "started\n"),
                    state_beside(
                        "idle",
                        json!([{ "type": "terminal", "terminalId": "x" },
                            { "type": "subagent", "sessionId": "s2" }]),
                    ),
                ]);
            } else {
                steps.extend([
                    tells_call(false, true, "t1", run(None)),
                    piece("one\n"),
                    tells_call(false, false, "t1", done),
                    piece("two\n"),
                    chunk("started\n"),
                    over(false, 3, "end_turn"),
                ]);
            }
            if gone {
                steps.extend([shell("/bin/sleep 0.3"), Step::Exit(3)]);
            } else {
                steps.push(Step::UntilInputCloses);
            }
            let cues = if gone {
                vec![]
            } else {
                vec![("started\n", vec![Event::InputClosed])]
            };
            let told = telling(steps, vec![line("go")], cues);
            let all = || format!("v2 {v2}, gone {gone}: {}\n{:#?}", told.drawn, told.events);
            assert_eq!(told.held.is_err(), gone, "{}", all());
            let last = last_of_each_call(&told);
            let sessions: &[&str] = if v2 { &["s1", "s2"] } else { &["s1"] };
            assert_eq!(last.len(), sessions.len(), "{}", all());
            for call in last.values() {
                assert!(call.contains(" completed "), "{}", all());
                assert!(!call.ends_with(" so far"), "{}", all());
            }
            // It was told so while its agent was there, and once since.
            let ends = told.events.iter().position(|line| line.contains(": end "));
            let (turn, after) = told.events.split_at(ends.unwrap() + 1);
            for session in sessions {
                let its = format!("fake {session} 1: call again t1 completed ");
                let said = |lines: &[String], so_far: bool| {
                    let its = lines.iter().filter(|line| line.starts_with(&its));
                    its.filter(|line| line.ends_with(" so far") == so_far)
                        .count()
                };
                assert_eq!(said(turn, true), 1, "{session}: {}", all());
                assert_eq!(said(after, false), 1, "{session}: {}", all());
                assert_eq!(said(after, true), 0, "{session}: {}", all());
            }
            if v2 {
                // Nor does anything go on beside its turns, of either.
                for session in sessions {
                    let none = format!("fake {session} ");
                    let said = after.iter().filter(|line| {
                        line.starts_with(&none) && line.ends_with(": background []")
                    });
                    assert_eq!(said.count(), 1, "{session}: {}", all());
                }
            }
        }
    }
}

// A person who quits while a turn goes on, and says to stop it, stops it as an
// interrupt does, in either version: the agent is told to stop in its session,
// what it had asked ends once, and the turn is told and kept as stopped. Only
// then does the chat end.
#[test]
fn quitting_stops_the_turn_in_hand_before_the_chat_ends() {
    for v2 in [false, true] {
        let dir = scratch();
        let kept = dir.join("kept");
        let mut steps = vec![Step::Keep(kept.clone())];
        steps.extend(begun(v2));
        let write = json!({ "toolCallId": "t1", "title": "Write", "kind": "edit" });
        steps.extend([
            says("m", "working\n"),
            asks_in(v2, "p1", write),
            expect_all(&[r#""method":"session/cancel""#, r#""sessionId":"s1""#]),
            answered("p1", "cancelled", None),
            over(v2, 3, "cancelled"),
            Step::UntilInputCloses,
        ]);
        let among = Among {
            seconds: Vec::new(),
            others: &Vec::new,
            recorded: true,
        };
        let terminal = Terminal {
            names: None,
            settle: Duration::ZERO,
            columns: &|| WIDE,
            colour: false,
            whole: false,
        };
        let beside = vec![
            ("2) Reject\n", vec![line("/quit")]),
            ("stop stops it first\n", vec![line("stop")]),
        ];
        let mut events = Vec::new();
        let (held, drawn, hints, record) = chat_reporting(
            steps,
            among,
            vec![line("go")],
            vec![],
            Some(beside),
            Some(terminal),
            &mut |source, event, _| events.push(support::told::told(source, event)),
        );
        let told = Held {
            held,
            events,
            drawn,
            record,
        };
        let all = || format!("v2 {v2}: {}\n{hints}\n{:#?}", told.drawn, told.events);
        told.held.as_ref().unwrap_or_else(|_| panic!("{}", all()));
        assert_eq!(stops(&kept, "s1"), 1, "{}", all());
        assert_eq!(outcomes(&kept, "p1"), ["cancelled"], "{}", all());
        assert_eq!(
            told.only(&["ends", "end", "failed"]),
            [r#"ends "p1" cancelled"#, "end cancelled"],
            "{}",
            all()
        );
        assert_eq!(answers_of(&told.record, "stopped"), ["cancelled"]);
        let stopping = "(stopping this turn; the chat ends after. /quit again ends it now)\n";
        assert!(hints.contains(stopping), "{}", all());
        assert!(told.drawn.ends_with("working\n(stopped)\n"), "{}", all());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

// ⚠ The same where another turn has begun since: a call that was left printing
// is held until that is over, so that once its agent is gone, or the chat is,
// it is told to print no more, once, as part of the turn it began in.
#[test]
fn what_was_left_printing_in_an_earlier_turn_prints_no_more_once_its_agent_is_gone() {
    let piece = |text: &str| {
        update(
            "tool_call_update",
            json!({ "toolCallId": "t1", "_meta": { "terminal_output_delta": { "data": text } } }),
        )
    };
    for v2 in [false, true] {
        for gone in [false, true] {
            let mut steps = begun(v2);
            let mut run = json!({ "title": "Run", "kind": "execute", "status": "in_progress",
                "rawInput": { "command": "make" } });
            let done = json!({ "status": "completed" });
            if v2 {
                run["content"] = json!([{ "type": "terminal", "terminalId": "x" }]);
                steps.extend([
                    tells_call(true, true, "t1", run),
                    prints_on("x", "one\n"),
                    tells_call(true, false, "t1", done),
                    prints_on("x", "two\n"),
                    says("m", "started\n"),
                    // It says nothing of what goes on beside its turns.
                    state("idle", Some("end_turn")),
                ]);
            } else {
                steps.extend([
                    tells_call(false, true, "t1", run),
                    piece("one\n"),
                    tells_call(false, false, "t1", done),
                    piece("two\n"),
                    chunk("started\n"),
                    over(false, 3, "end_turn"),
                ]);
            }
            steps.push(prompt("next"));
            if v2 {
                steps.extend([taken(4, "u2"), state("running", None)]);
            }
            steps.extend([says("n", "more\n"), over(v2, 4, "end_turn")]);
            let mut cues = vec![("started\n", vec![line("next")])];
            if gone {
                steps.extend([shell("/bin/sleep 0.3"), Step::Exit(3)]);
            } else {
                steps.push(Step::UntilInputCloses);
                cues.push(("more\n", vec![Event::InputClosed]));
            }
            let told = telling(steps, vec![line("go")], cues);
            let all = || format!("v2 {v2}, gone {gone}: {}\n{:#?}", told.drawn, told.events);
            assert_eq!(told.held.is_err(), gone, "{}", all());
            let ends = told.events.iter().rposition(|line| line.contains(": end "));
            let (turns, after) = told.events.split_at(ends.unwrap() + 1);
            let its = "fake s1 1: call again t1 completed ";
            let said = |lines: &[String], so_far: bool| {
                let its = lines.iter().filter(|line| line.starts_with(its));
                its.filter(|line| line.ends_with(" so far") == so_far)
                    .count()
            };
            assert_eq!(said(turns, true), 1, "{}", all());
            assert_eq!(said(after, false), 1, "{}", all());
            assert_eq!(said(after, true), 0, "{}", all());
        }
    }
}
