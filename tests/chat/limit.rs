//! An agent at the limit of its plan: who goes on with the message it could not
//! answer.

use super::notes::{ends, part};
use super::*;

const SAYS: &str = "You've hit your usage limit. Try again at 3pm.";

/// The answer to the message `id` of an agent whose plan allows no more, as
/// adapters give it.
fn at_the_limit(id: u64) -> Step {
    Step::Send(json!({ "jsonrpc": "2.0", "id": id,
        "error": { "code": -32603, "message": "Internal error", "data": { "message": SAYS } } }))
}

/// What an agent says of its plan as it works.
fn plan(status: &str, used: f64, resets: u64) -> Step {
    update(
        "usage_update",
        json!({ "used": 5, "size": 10, "_meta": { "_claude/rateLimit": {
            "status": status, "rateLimitType": "five_hour", "utilization": used,
            "resetsAt": resets } } }),
    )
}

// The message goes to the one that is picked, behind all it missed, shown first
// as any hand-over is; nobody is picked for the person, and no keeps it where
// it is.
#[test]
fn who_goes_on_is_asked_where_a_plan_allows_no_more() {
    for picks in ["2", "no", "yes"] {
        let checkout = Checkout::new();
        let kept = |name: &str| checkout.0.join(name);
        let mut first = vec![Step::Keep(kept("to-fake"))];
        first.extend(opening());
        first.extend([
            prompt("plan it"),
            chunk("half of it"),
            at_the_limit(3),
            Step::UntilInputCloses,
        ]);
        // It answers nearly all, and its own plan allows no more then either.
        let answers = |name: &str| {
            let mut steps = vec![Step::Keep(kept(&format!("to-{name}")))];
            steps.extend(opening_as(name, serde_json::Value::Null));
            steps.extend([
                expect(r#""method":"session/prompt""#),
                chunk("nearly all of it"),
                at_the_limit(3),
                Step::UntilInputCloses,
            ]);
            steps
        };
        let mut thens = vec![
            typing("> ", "plan it"),
            typing("a number, or no? ", "7"),
            typing("a number, or no? ", picks),
        ];
        match picks {
            "2" => thens.extend([
                typing("yes or no? ", "yes"),
                typing("a number, or no? ", "no"),
            ]),
            // With two to pick from a yes says nothing of which.
            "yes" => thens.push(typing("a number, or no? ", "no")),
            _ => {}
        }
        thens.push(ends());
        let (held, drawn, hints, _) = chat_in_among(
            &checkout,
            first,
            vec![
                ("one-acp", "One", answers("One")),
                ("two-acp", "Two", answers("Two")),
            ],
            thens,
        );
        held.unwrap();
        let question = "? Fake is at the limit of its plan: which other agent goes on with your \
                        message?\n  1) One\n  2) Two\n  (what else it would be sent is shown \
                        first; no sends nothing)\n";
        assert_eq!(hints.matches(question).count(), 1, "{hints}");
        assert!(hints.contains("(answer with one of the numbers, or no)\n"));
        assert!(!kept("to-One").exists(), "{hints}");
        let sent = support::prompts(&kept("to-Two"));
        if picks == "2" {
            assert!(drawn.contains("nearly all of it\n"), "{drawn}");
            let next = "? Two is at the limit of its plan: which other agent goes on with your \
                        message?\n  1) One\n  2) Fake (at the limit of its plan too, as it \
                        last said)\n";
            assert!(hints.contains(next), "{hints}");
            let [told, message] = &sent[0][..] else {
                panic!("{sent:?}");
            };
            assert_eq!(message, "plan it");
            let said = part(told, "What has happened in the chat, in order:\n", "\n\n");
            assert!(!said.contains("plan it"), "it follows that: {said}");
            assert!(said.contains("half of it"), "{said}");
        } else {
            assert!(sent.is_empty(), "{sent:?}");
            assert!(
                drawn.contains("(nothing was sent; still Fake)\n"),
                "{drawn}"
            );
        }
        assert_eq!(support::prompts(&kept("to-fake")).len(), 1);
    }
}

// ⚠ A review goes on as one alone: in the review mode of the one that is picked,
// which is chosen before it is sent anything, and nowhere where there is none.
#[test]
fn a_review_goes_on_in_the_review_mode_of_another_alone() {
    let checkout = Checkout::new();
    let to = |name: &str| checkout.0.join(format!("to-{name}"));
    let stops = |mut steps: Vec<Step>| {
        steps.extend([
            expect(r#""method":"session/prompt""#),
            at_the_limit(3),
            Step::UntilInputCloses,
        ]);
        steps
    };
    let mut fake = vec![Step::Keep(to("fake"))];
    fake.extend(stops(opening()));
    let limited = stops(opening_as("Rev", with_modes("plan")));
    let mut other = vec![Step::Keep(to("other"))];
    other.extend(opening_as("Other", with_modes("ask")));
    other.extend([
        expect_all(&[r#""configId":"mode""#, r#""value":"plan""#]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": with_modes("plan") } })),
        expect(r#""method":"session/prompt""#),
        chunk("looked"),
        plan("allowed", 1.0, u64::MAX / 4),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let modes = ["rev-acp", "other-acp"].map(|id| (id.to_owned(), "plan".to_owned()));
    let (held, drawn, hints, _) = chat_with_modes(
        &checkout,
        fake,
        vec![("rev-acp", "Rev", limited), ("other-acp", "Other", other)],
        vec![
            // One to an agent that does not review is a message like any other.
            typing("> ", "plan it"),
            typing("a number, or no? ", "no"),
            typing("> ", "/reviewer @rev look at it"),
            typing("yes or no? ", "yes"),
            // It has no mode to review in: that is said, and it is asked again.
            typing("a number, or no? ", "2"),
            typing("a number, or no? ", "1"),
            typing("yes or no? ", "yes"),
            ends(),
        ],
        Some(&modes.into()),
    );
    held.unwrap_or_else(|why| panic!("{why:#}\n{hints}"));
    for said in [
        "? Fake is at the limit of its plan: which other agent goes on with your message?\n  \
         1) Rev\n  2) Other\n",
        "? Rev is at the limit of its plan: which other agent goes on with your review, in its \
         own review mode?\n  1) Other\n  2) Fake (no provider review mode configured)\n",
        "(nothing was sent; no provider review mode configured for Fake.",
        "(Other reviews in provider mode plan.",
    ] {
        assert_eq!(hints.matches(said).count(), 1, "{said}\n{hints}");
    }
    assert_eq!(support::prompts(&to("fake")).len(), 1, "{hints}");
    let sent = support::prompts(&to("other"));
    let [told, message] = &sent[0][..] else {
        panic!("{sent:?}");
    };
    assert_eq!(message, "look at it");
    assert!(
        told.contains("The developer made Other a reviewer."),
        "{told}"
    );
    // Who could go on with the next one is named as a line has it reviewed.
    let next = "/reviewer @rev-acp or /reviewer @fake before a message sends it to another agent)";
    assert!(drawn.contains(next), "{drawn}");
}

// ⚠ An agent can end itself over its limit, with none before it to go back to.
// Who goes on is asked all the same, and has the chat from there on, also where
// its first turn fails. Only where nobody goes on does the chat end with it.
#[test]
fn another_goes_on_though_the_agent_at_its_limit_is_gone() {
    let gone = "(Fake stopped: the chat goes on only with another agent)\n";
    for (answers, fails) in [
        (&["yes"][..], false),
        (&["yes"], true),
        (&["no"], false),
        (&[], false),
    ] {
        let checkout = Checkout::new();
        let kept = checkout.0.join("to-one");
        let mut first = opening();
        first.extend([prompt("plan it"), at_the_limit(3), Step::Exit(1)]);
        let mut one = vec![Step::Keep(kept.clone())];
        one.extend(opening_as("One", serde_json::Value::Null));
        one.push(expect(r#""method":"session/prompt""#));
        one.push(match fails {
            true => Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
                "error": { "code": -32603, "message": "overloaded" } })),
            false => done(3, "end_turn"),
        });
        one.extend([
            expect(r#""method":"session/prompt""#),
            chunk("and on"),
            done(4, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let picks = if answers.is_empty() { "no" } else { "1" };
        let mut thens = vec![typing("> ", "plan it"), typing(gone, picks)];
        thens.extend(answers.iter().map(|answer| typing("yes or no? ", answer)));
        let goes_on = answers == ["yes"];
        if goes_on {
            thens.push(typing("> ", "go on"));
            // Nothing says what it kept of the turn that failed: that is shown again.
            thens.extend(fails.then(|| typing("yes or no? ", "yes")));
            thens.push(ends());
        }
        let (held, drawn, hints, _) =
            chat_in_among(&checkout, first, vec![("one-acp", "One", one)], thens);
        let sent: Vec<String> = support::prompts(&kept)
            .into_iter()
            .map(|sent| sent.last().unwrap().clone())
            .collect();
        // What a no does by then is said with the question.
        let ends = "no sends nothing and ends the chat, as Fake has stopped\n";
        let asked = usize::from(!answers.is_empty());
        assert_eq!(hints.matches(ends).count(), asked, "{hints}");
        assert!(!hints.contains("Fake stays"), "{hints}");
        if goes_on {
            held.unwrap_or_else(|why| panic!("{why:#}\n{drawn}\n{hints}"));
            assert_eq!(sent, ["plan it", "go on"], "{hints}");
            assert!(!drawn.contains("(back to"), "{drawn}");
            assert!(drawn.ends_with("and on\n"), "{drawn}");
        } else {
            assert_eq!(held.unwrap_err().to_string(), "the agent stopped");
            assert!(sent.is_empty(), "{sent:?}");
            let still = "(nothing was sent; still Fake, which has stopped)\n";
            assert!(drawn.contains(still), "{drawn}");
        }
    }
}

// The agent that worked before it can be gone too by the time one is picked: it is
// offered all the same, and is started anew, as naming it would.
#[test]
fn the_one_that_is_picked_is_started_anew_where_it_has_stopped() {
    let checkout = Checkout::new();
    let go = checkout.0.join("go");
    let kept = checkout.0.join("to-fake");
    let mut first = opening();
    first.extend([
        prompt("plan it"),
        chunk("planned"),
        done(3, "end_turn"),
        shell("until [ -e ../go ]; do /bin/sleep 0.02; done"),
        Step::Exit(1),
    ]);
    let mut one = opening_as("One", serde_json::Value::Null);
    one.extend([
        expect(r#""method":"session/prompt""#),
        at_the_limit(3),
        Step::UntilInputCloses,
    ]);
    let mut again = vec![Step::Keep(kept.clone())];
    again.extend(opening());
    again.extend([
        expect(r#""method":"session/prompt""#),
        chunk("built"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in_among(
        &checkout,
        first,
        vec![("one-acp", "One", one), ("fake", "Fake", again)],
        vec![
            typing("> ", "plan it"),
            typing("> ", "@one build it"),
            typing("yes or no? ", "yes"),
            then("a number, or no? ", || {
                std::fs::write(&go, "").unwrap();
                vec![]
            }),
            typing(
                "(Fake stopped: the chat goes on only with another agent)\n",
                "1",
            ),
            typing("yes or no? ", "yes"),
            ends(),
        ],
    );
    held.unwrap_or_else(|why| panic!("{why:#}\n{drawn}\n{hints}"));
    assert!(hints.contains("(starting Fake)\n"), "{hints}");
    let sent = support::prompts(&kept);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].last().unwrap(), "build it");
    assert!(sent[0][0].contains("> planned\n"), "{sent:?}");
    assert!(drawn.ends_with("built\n"), "{drawn}");
}

// Its plan can refuse a turn that ends as any does. One that only comes to its
// limit, having answered, is said once, with who could go on; one reached
// before is no news once it is past; and what was refused in a turn that was
// stopped is none of the next one's.
#[test]
fn a_plan_that_comes_to_its_limit_is_said_once() {
    let checkout = Checkout::new();
    let later = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 7_290;
    let mut first = opening();
    first.push(update(
        "available_commands_update",
        json!({ "availableCommands": [{ "name": "compact", "description": "" }] }),
    ));
    let nothing = || update("current_mode_update", json!({ "currentModeId": "default" }));
    for (id, (said, reason)) in (3..).zip([
        (plan("rejected", 1.0, 5), "cancelled"),
        (nothing(), "end_turn"),
        (plan("allowed_warning", 0.9, later), "end_turn"),
        (plan("allowed", 1.0, later), "end_turn"),
        (plan("allowed", 1.0, later), "end_turn"),
        (plan("rejected", 1.0, 5), "end_turn"),
        (plan("rejected", 1.0, later), "end_turn"),
    ]) {
        first.extend([
            expect(r#""method":"session/prompt""#),
            said,
            chunk("said\n"),
            done(id, reason),
        ]);
    }
    first.push(Step::UntilInputCloses);
    let (held, drawn, hints, _) = chat_in_among(
        &checkout,
        first,
        vec![("one-acp", "One", opening_as("One", serde_json::Value::Null))],
        vec![
            typing("> ", "stopped"),
            typing("> ", "after it"),
            typing("> ", "one"),
            typing("> ", "two"),
            typing("> ", "three"),
            typing("> ", "four"),
            typing("a number, or no? ", "no"),
            typing("> ", "/compact"),
            ends(),
        ],
    );
    held.unwrap();
    let limit = "Fake is at the limit of its plan (100% of the five hour limit, resets in 2h 1m)";
    let line = format!("({limit}: @one-acp before a message sends it to another agent)\n");
    // As the second turn ends; and as the last does, whose message is a command
    // of its own that means nothing to another.
    assert_eq!(drawn.matches(&line).count(), 2, "{drawn}");
    let [_, after] = drawn.splitn(2, &line).collect::<Vec<_>>()[..] else {
        panic!("{drawn}");
    };
    assert_eq!(after.matches("said\n").count(), 3, "{drawn}");
    // Refused, for a limit that is past by now.
    let question = "? Fake is at the limit of its plan: which other agent";
    assert_eq!(hints.matches(question).count(), 1, "{hints}");
}

// Where nobody is there to be asked, who could go on is said, and nothing goes
// anywhere by itself; another failure is none of a plan's; and with no other
// agent there is nothing to offer.
#[test]
fn a_limit_moves_no_message_by_itself() {
    // What is typed behind it is the next message, and answers nothing.
    let fails = |step: Step| {
        let mut steps = opening();
        steps.extend([prompt("go"), step, prompt("yes")]);
        steps.extend([chunk("go on"), done(4, "end_turn"), Step::UntilInputCloses]);
        steps
    };
    let other = || {
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
        "error": { "code": -32603, "message": "the model is overloaded" } }))
    };
    let one = || vec![("one-acp", "One", vec![expect("nothing")])];
    let says = "(Fake is at the limit of its plan: @one-acp before a message sends it to another \
                agent)\n";
    let fell = "(the agent could not answer: Internal error: You've hit your usage limit. Try \
                again at 3pm.)\n";
    for (step, seconds, said, last) in [
        (at_the_limit(3), one(), 1, says),
        (
            other(),
            one(),
            0,
            "(the agent could not answer: the model is overloaded)\n",
        ),
        (at_the_limit(3), vec![], 0, fell),
    ] {
        let among = Among {
            seconds,
            others: &Vec::new,
            recorded: false,
        };
        // The pipe stays open meanwhile.
        let next = vec![line("yes"), Event::InputClosed];
        let (held, drawn, _, _) = chat_among(
            fails(step),
            among,
            vec![line("go")],
            vec![(last, next)],
            None,
            (Duration::ZERO, false),
        );
        held.unwrap();
        assert_eq!(drawn.matches(says).count(), said, "{drawn}");
        assert_eq!(drawn.matches("limit of its plan").count(), said, "{drawn}");
        assert!(drawn.contains("(the agent could not answer: "), "{drawn}");
        assert!(drawn.ends_with("go on\n"), "{drawn}");
    }
}

// What the one that is picked would be sent is shown first, as the question says,
// also where the chat had gone back to it by itself; and the message, which it
// is sent behind that, is not in it too.
#[test]
fn what_goes_to_the_one_that_is_picked_is_shown_first() {
    let checkout = Checkout::new();
    let kept = checkout.0.join("to-fake");
    let mut first = vec![Step::Keep(kept.clone())];
    first.extend(opening());
    first.extend([
        prompt("hello"),
        chunk("hi"),
        done(3, "end_turn"),
        expect(r#""method":"session/prompt""#),
        chunk("done"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("One", serde_json::Value::Null);
    second.extend([
        expect(r#""method":"session/prompt""#),
        chunk("half of it"),
        at_the_limit(3),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in_among(
        &checkout,
        first,
        vec![("one-acp", "One", second)],
        vec![
            typing("> ", "hello"),
            typing("> ", "/one do the PLAN"),
            typing("yes or no? ", "yes"),
            typing("a number, or no? ", "1"),
            typing("yes or no? ", "yes"),
            ends(),
        ],
    );
    held.unwrap();
    assert!(
        drawn.contains("(back to Fake: One's turn failed)\n"),
        "{drawn}"
    );
    let shown = part(
        &hints,
        "Before your message, Fake would be sent this",
        "Your message:",
    );
    assert!(shown.contains("half of it"), "{shown}");
    let sent = support::prompts(&kept);
    assert_eq!(sent[1].len(), 2, "{sent:?}");
    assert_eq!(
        sent[1].concat().matches("do the PLAN").count(),
        1,
        "{sent:?}"
    );
    assert_eq!(sent[1][1], "do the PLAN");
}

#[test]
fn a_chat_ending_after_the_turn_does_not_ask_who_goes_on() {
    let mut first = opening();
    first.extend([
        prompt("one"),
        permission("p1", "run it"),
        answered("p1", "selected", Some("allow")),
        at_the_limit(3),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in_among(
        &Checkout::new(),
        first,
        vec![("other-acp", "Other", opening())],
        vec![
            typing("> ", "one"),
            typing("asks permission: \"run it\"", "/quit"),
            typing("Still going", "wait"),
            typing("the chat ends after", "1"),
        ],
    );
    held.unwrap();
    assert!(drawn.contains(SAYS), "{drawn}");
    assert!(!hints.contains("which other agent"), "{hints}");
}

#[test]
fn an_exclusion_applies_to_the_message_at_a_plan_limit() {
    for reopen in [false, true] {
        let checkout = Checkout::new();
        let mut first = opening();
        first.extend([prompt("private"), at_the_limit(3), Step::UntilInputCloses]);
        let to = checkout.0.join("to-other");
        let other = || {
            notes::turns(
                &to,
                opening_as("Other", serde_json::Value::Null),
                vec![vec![chunk("ok")]],
            )
        };
        let mut thens = vec![typing("> ", "private"), typing("a number, or no? ", "1")];
        if reopen {
            thens.push(typing("yes or no? ", "/quit"));
        } else {
            thens.extend([typing("yes or no? ", "/exclude 1 @other"), ends()]);
        }
        let (held, _, mut hints, _) = chat_in_among(
            &checkout,
            first,
            vec![("other-acp", "Other", other())],
            thens,
        );
        held.unwrap();
        if reopen {
            let mut start = opening();
            start.push(Step::UntilInputCloses);
            let (held, _, again, _) = chat_in_among(
                &checkout,
                start,
                vec![("other-acp", "Other", other())],
                notes::in_turn(&["/exclude 1", "/retry"]),
            );
            held.unwrap();
            hints = again;
        }
        assert!(
            hints.contains("nothing was sent; #1 is kept from Other"),
            "{hints}"
        );
        assert!(support::prompts(&to).is_empty());
    }
}
