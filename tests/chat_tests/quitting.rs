//! Quitting, with nothing going and with a turn or a review at work.

use super::*;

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
                    line("/remember never save this"),
                    line("/runs"),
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
         second\n(4 held messages were not sent)\n"
    );
}

/// A script cannot grant permission with a line after its exit.
#[test]
fn quit_from_a_script_refuses_a_pending_permission() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        permission("p", "Write file"),
        answered("p", "cancelled", None),
        chunk("declined"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![(
            "3) Reject\n",
            vec![line(" /exit "), line("yes"), Event::InputClosed],
        )],
    );
    held.unwrap();
    assert!(drawn.contains("declined"), "{drawn}");
    assert!(!drawn.contains("answer with"), "{drawn}");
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
