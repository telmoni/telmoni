//! An agent at the limit of its plan: who goes on with the message it could not
//! answer.

use super::notes::ends;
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
