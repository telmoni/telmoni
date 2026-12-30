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
