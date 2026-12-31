//! Reviews use only a provider mode explicitly chosen for the agent.

use super::notes::{ends, in_turn, turns};
use super::*;

struct Came {
    held: anyhow::Result<()>,
    drawn: String,
    hints: String,
    record: String,
    sent: Vec<Vec<String>>,
}

pub(super) fn configured() -> BTreeMap<String, String> {
    ["fake", "other-acp"]
        .map(|id| (id.to_owned(), "plan".to_owned()))
        .into()
}

fn with_other(checkout: &Checkout, actions: Vec<Vec<Step>>, thens: Vec<Then<'_>>) -> Came {
    with_settings(checkout, actions, thens, &configured())
}

fn with_settings(
    checkout: &Checkout,
    actions: Vec<Vec<Step>>,
    thens: Vec<Then<'_>>,
    modes: &BTreeMap<String, String>,
) -> Came {
    let to = checkout.0.join("to-other");
    let _ = std::fs::remove_file(&to);
    let other = turns(&to, opening_as("Other", with_modes("plan")), actions);
    let seconds = vec![("other-acp", "Other", other)];
    let fake = turns(
        &checkout.0.join("to-fake"),
        opening(),
        vec![vec![chunk("DONE")], vec![chunk("DONE")]],
    );
    let (held, drawn, hints, record) = chat_with_modes(checkout, fake, seconds, thens, Some(modes));
    let sent = if to.exists() {
        support::prompts(&to)
    } else {
        vec![]
    };
    Came {
        held,
        drawn,
        hints,
        record,
        sent,
    }
}

#[test]
fn a_review_stays_in_the_same_session_until_the_person_ends_it() {
    let checkout = Checkout::new();
    let came = with_other(
        &checkout,
        vec![
            vec![chunk("FOUND ONE")],
            vec![chunk("FOUND TWO")],
            vec![chunk("PLAIN")],
        ],
        in_turn(&[
            "do it",
            "/reviewer @other look at it",
            "yes",
            "/mode auto",
            "and the tests",
            "/reviewer",
            "/reviewer off",
            "/reviewer",
            "now change it",
            "yes",
        ]),
    );
    came.held.unwrap();
    let sent: Vec<_> = came.sent.iter().map(|sent| sent.last().unwrap()).collect();
    assert_eq!(
        sent,
        ["look at it", "and the tests", "now change it"],
        "{}",
        came.hints
    );
    assert!(came.sent[0][0].contains("The developer made Other a reviewer. Review without changing files, including through commands and child processes."));
    assert!(came.sent[2][0].contains("The developer ended the review requirement for Other"));
    for said in [
        "@other is the agent Other",
        "Other reviews in provider mode plan",
        "Use /reviewer off before changing its mode.",
        "provider review mode required for Other (@other-acp, plan)",
        "Its provider mode stays unchanged.",
        "nobody reviews here.",
    ] {
        assert!(came.hints.contains(said), "{said}\n{}", came.hints);
    }
}

#[test]
fn a_message_that_asks_another_agent_for_a_review_is_asked_about() {
    for kept in ["yes", "no"] {
        let checkout = Checkout::new();
        let came = with_other(
            &checkout,
            vec![vec![chunk("FOUND ONE")]],
            in_turn(&[
                "Review what is there",
                "@other Review the change against the plan.",
                kept,
                "yes",
            ]),
        );
        came.held.unwrap();
        let question = "? Use Other's provider review mode plan? yes requires it, no sends with normal permissions\n";
        assert_eq!(came.hints.matches(question).count(), 1, "{}", came.hints);
        assert_eq!(came.sent.len(), 1, "{}", came.hints);
        assert_eq!(
            came.sent[0].last().unwrap(),
            "Review the change against the plan."
        );
        assert_eq!(
            came.sent[0][0].contains("made Other a reviewer"),
            kept == "yes"
        );
        assert_eq!(came.record.contains("\"reviews\""), kept == "yes");
    }
}

// ⚠ Where nothing has to be shown first, a no sends the message at once: a yes
// right behind it, for the question there often is, is no message.
#[test]
fn a_yes_behind_the_no_to_a_review_question_is_no_message() {
    let checkout = Checkout::new();
    let came = with_other(
        &checkout,
        vec![vec![chunk("FOUND ONE")], vec![chunk("FOUND TWO")]],
        vec![
            typing("> ", "@other Review the plan."),
            then("yes or no? ", || vec![line("no"), line("yes")]),
            ends(),
        ],
    );
    came.held.unwrap();
    assert_eq!(came.sent, [["Review the plan."]], "{}", came.hints);
    let told = "(not sent: \"yes\". Nothing was asked)";
    assert!(came.hints.contains(told), "{}", came.hints);
}

// ⚠ The agent at work can stop while the person is asked how another is to review:
// that one has the chat all the same, as they answer.
#[test]
fn a_review_that_is_asked_about_outlives_the_agent_at_work() {
    for kept in ["yes", "no"] {
        let checkout = Checkout::new();
        let go = checkout.0.join("go");
        let to = checkout.0.join("to-other");
        let mut first = opening();
        first.extend([
            prompt("do it"),
            chunk("DONE"),
            done(3, "end_turn"),
            shell("until [ -e ../go ]; do /bin/sleep 0.02; done"),
            Step::Exit(1),
        ]);
        let other = opening_as("Other", with_modes("plan"));
        let other = turns(&to, other, vec![vec![chunk("FOUND ONE")]]);
        let (held, drawn, hints, record) = chat_with_modes(
            &checkout,
            first,
            vec![("other-acp", "Other", other)],
            vec![
                typing("> ", "do it"),
                typing("> ", "@other Review the change."),
                then("no sends with normal permissions\n", || {
                    std::fs::write(&go, "").unwrap();
                    vec![]
                }),
                typing(
                    "(Fake stopped: the chat goes on only with another agent)\n",
                    kept,
                ),
                typing("yes or no? ", "yes"),
                ends(),
            ],
            Some(&configured()),
        );
        held.unwrap_or_else(|why| panic!("{why:#}\n{drawn}\n{hints}"));
        let sent = support::prompts(&to);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].last().unwrap(), "Review the change.");
        assert!(drawn.ends_with("FOUND ONE\n"), "{drawn}");
        assert_eq!(record.contains("\"reviews\""), kept == "yes", "{record}");
    }
}

#[test]
fn why_there_is_no_review_is_said() {
    let checkout = Checkout::new();
    let came = with_settings(
        &checkout,
        vec![vec![chunk("PLAIN")]],
        in_turn(&[
            "do it",
            "/reviewer",
            "/reviewer @other look at it",
            "@other review it",
            "yes",
        ]),
        &BTreeMap::new(),
    );
    came.held.unwrap();
    for said in [
        "nobody reviews here",
        "nothing was sent; no provider review mode configured for Other",
        "telmoni agent review-mode other-acp <mode-id>",
        "This message uses normal permissions.",
    ] {
        assert!(came.hints.contains(said), "{said}\n{}", came.hints);
    }
    assert_eq!(came.sent.len(), 1);
    assert_eq!(came.sent[0].last().unwrap(), "review it");
    assert!(!came.record.contains("\"reviews\""));
}

#[test]
fn an_agent_that_reviews_does_so_in_a_chat_reopened() {
    let checkout = Checkout::new();
    let to = checkout.0.join("to-review");
    let run = |lines: &[&'static str], modes: &BTreeMap<String, String>| {
        let _ = std::fs::remove_file(&to);
        let fake = turns(
            &to,
            opening_offering(with_modes("plan")),
            vec![vec![chunk("DONE")]],
        );
        let (held, drawn, hints, _) =
            chat_with_modes(&checkout, fake, vec![], in_turn(lines), Some(modes));
        held.unwrap();
        (drawn, hints, support::prompts(&to))
    };
    let (_, hints, sent) = run(&["/reviewer look at it", "yes"], &configured());
    assert!(
        hints.contains("Fake reviews in provider mode plan"),
        "{hints}"
    );
    assert_eq!(sent[0].last().unwrap(), "look at it");
    let (drawn, _, sent) = run(&["go on", "yes"], &configured());
    assert!(drawn.ends_with("DONE\n"), "{drawn}");
    assert_eq!(sent[0].last().unwrap(), "go on");
    let (drawn, hints, sent) = run(&["go on"], &BTreeMap::new());
    assert!(
        drawn.contains("Fake still reviews here")
            && hints.contains("nothing was sent; no provider review mode configured"),
        "{drawn}{hints}"
    );
    assert!(sent.is_empty());
}

#[test]
fn review_selects_the_providers_mode_in_both_versions_of_acp() {
    for v2 in [false, true] {
        let checkout = Checkout::new();
        let to = checkout.0.join("to-review");
        let mut steps = vec![Step::Keep(to.clone())];
        if v2 {
            let modes = |selected: &str| {
                json!([{"configId":"access","type":"select","category":"mode",
                "currentValue":selected,"options":[{"value":"ask"},{"value":"plan"}]}])
            };
            let mut opened = opening_v2("Fake");
            opened.pop();
            steps.extend(opened);
            steps.extend([
                Step::Send(json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","configOptions":modes("ask")}})),
                expect_all(&[r#""method":"session/set_config_option""#,r#""configId":"access""#,r#""type":"id""#,r#""value":"plan""#]),
                Step::Send(json!({"jsonrpc":"2.0","id":3,"result":{"configOptions":modes("plan")}})),
                prompt("look"),
                taken(4,"u1"),
                state("running",None),
                says("a1","reviewed"),
                state("idle",Some("end_turn")),
            ]);
        } else {
            let mut opened = opening();
            opened.pop();
            steps.extend(opened);
            steps.extend([
                Step::Send(
                    json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","modes":{
                    "currentModeId":"ask","availableModes":[{"id":"ask"},{"id":"plan"}]}}}),
                ),
                expect_all(&[r#""method":"session/set_mode""#, r#""modeId":"plan""#]),
                Step::Send(json!({"jsonrpc":"2.0","id":3,"result":{}})),
                prompt("look"),
                chunk("reviewed"),
                done(4, "end_turn"),
            ]);
        }
        steps.push(Step::UntilInputCloses);
        let (held, drawn, hints, _) = chat_with_modes(
            &checkout,
            steps,
            vec![],
            in_turn(&["/reviewer look", "yes"]),
            Some(&configured()),
        );
        held.unwrap();
        assert!(drawn.contains("reviewed"), "{drawn} {hints}");
        assert_eq!(support::prompts(&to).len(), 1);
    }
}

#[test]
fn an_empty_legacy_reply_cannot_override_a_conflicting_mode_update() {
    let checkout = Checkout::new();
    let to = checkout.0.join("to-review");
    let mut fake = vec![Step::Keep(to.clone())];
    fake.extend(opening());
    fake.pop();
    fake.extend([
        Step::Send(
            json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","modes":{
            "currentModeId":"ask","availableModes":[{"id":"ask"},{"id":"plan"}]}}}),
        ),
        expect_all(&[r#""method":"session/set_mode""#, r#""modeId":"plan""#]),
        update("current_mode_update", json!({"currentModeId":"ask"})),
        Step::Send(json!({"jsonrpc":"2.0","id":3,"result":{}})),
        Step::UntilInputCloses,
    ]);
    let (held, _, hints, record) = chat_with_modes(
        &checkout,
        fake,
        vec![],
        in_turn(&["/reviewer look"]),
        Some(&configured()),
    );
    held.unwrap();
    assert!(hints.contains("did not confirm"), "{hints}");
    assert!(!record.contains("\"reviews\""));
    assert!(support::prompts(&to).is_empty());
}

#[test]
fn a_review_needs_the_exact_mode_id_and_confirmation() {
    for (mode, reply) in [
        ("Plan Only", None),
        ("PLAN", None),
        ("3", None),
        ("plan", Some(json!({"result":{}}))),
        (
            "plan",
            Some(json!({"result":{"configOptions":with_modes("ask")}})),
        ),
        ("plan", Some(json!({"result":{"configOptions":[]}}))),
        (
            "plan",
            Some(json!({"error":{"code":-32602,"message":"no"}})),
        ),
    ] {
        let checkout = Checkout::new();
        let to = checkout.0.join("to-review");
        let mut fake = vec![Step::Keep(to.clone())];
        fake.extend(opening_offering(with_modes("ask")));
        let change = reply.is_some();
        if let Some(mut reply) = reply {
            reply["id"] = json!(3);
            reply["jsonrpc"] = json!("2.0");
            fake.extend([
                expect_all(&[
                    r#""method":"session/set_config_option""#,
                    r#""value":"plan""#,
                ]),
                Step::Send(reply),
            ]);
        }
        fake.push(Step::UntilInputCloses);
        let modes = BTreeMap::from([("fake".to_owned(), mode.to_owned())]);
        let (held, _, hints, record) = chat_with_modes(
            &checkout,
            fake,
            vec![],
            in_turn(&["/reviewer look"]),
            Some(&modes),
        );
        held.unwrap();
        assert!(
            hints.contains(if change {
                "did not confirm"
            } else {
                "does not offer"
            }),
            "{hints}"
        );
        assert!(!record.contains("\"reviews\""));
        assert!(support::prompts(&to).is_empty());
        assert_eq!(
            std::fs::read_to_string(to)
                .unwrap()
                .contains("session/set_config_option"),
            change
        );
    }
}

// ⚠ A mode that the person picked with /mode is shown as the one its agent is in,
// also where the agent did not say so. That is not enough for a review, which has
// it say so first.
#[test]
fn a_mode_that_was_picked_but_never_confirmed_is_not_enough_for_a_review() {
    let checkout = Checkout::new();
    let to = checkout.0.join("to-review");
    let mut fake = vec![Step::Keep(to.clone())];
    fake.extend(opening_offering(with_modes("ask")));
    for id in [3, 4] {
        fake.extend([
            expect_all(&[
                r#""method":"session/set_config_option""#,
                r#""value":"plan""#,
            ]),
            Step::Send(json!({"jsonrpc":"2.0","id":id,"result":{}})),
        ]);
    }
    fake.push(Step::UntilInputCloses);
    let (held, drawn, hints, _) = chat_with_modes(
        &checkout,
        fake,
        vec![],
        in_turn(&["/mode plan", "/reviewer look"]),
        Some(&configured()),
    );
    held.unwrap();
    assert!(drawn.contains("(mode: Plan Only)"), "{drawn}");
    assert!(
        hints.contains("Fake did not confirm provider review mode plan."),
        "{hints}"
    );
    assert!(support::prompts(&to).is_empty());
}

// ⚠ The mode is looked at once more as the last thing before a message goes: its
// agent can leave it after the person said yes.
#[test]
fn a_mode_that_is_left_after_the_yes_sends_nothing() {
    let checkout = Checkout::new();
    let to = checkout.0.join("to-review");
    let mut fake = vec![Step::Keep(to.clone())];
    fake.extend(opening_offering(with_modes("plan")));
    fake.push(Step::UntilInputCloses);
    let leaves = || {
        let update =
            json!({"sessionUpdate":"config_option_update","configOptions":with_modes("auto")});
        Event::Agent(
            0,
            Incoming::Notification {
                method: "session/update".to_owned(),
                params: json!({"sessionId":"s1","update":update}),
            },
        )
    };
    let (held, _, hints, _) = chat_with_modes(
        &checkout,
        fake,
        vec![],
        vec![
            typing("> ", "/reviewer look"),
            // What is said between the first look at the mode and the last.
            then("yes or no? ", || {
                grows(&checkout);
                vec![line("yes")]
            }),
            then("nothing here tells whether files change", || vec![leaves()]),
            ends(),
        ],
        Some(&configured()),
    );
    held.unwrap();
    assert!(
        hints.contains("(nothing was sent. The provider no longer confirms review mode.)"),
        "{hints}"
    );
    assert!(support::prompts(&to).is_empty());
}

// ⚠ A review that was cut short is tried again only in the provider's mode: a
// session that starts in another is put in it first. Where that is not offered,
// not confirmed or not configured, that is said, nothing is sent, and the message
// is there to be tried once more.
#[test]
fn a_review_tried_again_needs_the_mode_too() {
    let checkout = Checkout::new();
    let to = checkout.0.join("to-review");
    let review = |opens: &str, steps: Vec<Step>, lines: Vec<Then<'_>>, mode: &str| {
        let _ = std::fs::remove_file(&to);
        let mut fake = vec![Step::Keep(to.clone())];
        fake.extend(opening_offering(with_modes(opens)));
        fake.extend(steps);
        let modes = BTreeMap::from([("fake".to_owned(), mode.to_owned())]);
        chat_with_modes(&checkout, fake, vec![], lines, Some(&modes))
    };
    let dies = vec![prompt("look"), Step::Exit(1)];
    let lines = vec![typing("> ", "/reviewer look"), typing("yes or no? ", "yes")];
    let (held, ..) = review("plan", dies, lines, "plan");
    held.unwrap_err();
    checkout.killed_in_its_turn();

    let asked = || {
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"plan""#,
        ])
    };
    let answer = |mut reply: serde_json::Value| {
        (reply["jsonrpc"], reply["id"]) = (json!("2.0"), json!(3));
        Step::Send(reply)
    };
    let refused = answer(json!({"error":{"code":-32602,"message":"no"}}));
    for (mode, steps, why) in [
        (
            "locked",
            vec![],
            "Fake does not offer the configured review mode locked in this session.",
        ),
        (
            "plan",
            vec![asked(), refused],
            "Fake did not confirm provider review mode plan.",
        ),
        ("", vec![], "no provider review mode configured for Fake."),
    ] {
        let mut steps = steps;
        steps.push(Step::UntilInputCloses);
        let (held, drawn, hints, _) = review("ask", steps, in_turn(&["/retry", "yes"]), mode);
        held.unwrap();
        let said = format!("(nothing was sent; {why}");
        assert_eq!(hints.matches(&said).count(), 1, "{said}\n{drawn}{hints}");
        assert!(support::prompts(&to).is_empty(), "{why}");
    }

    let confirmed = answer(json!({"result":{"configOptions":with_modes("plan")}}));
    let steps = vec![
        asked(),
        confirmed,
        expect(r#""method":"session/prompt""#),
        chunk("FOUND ONE"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ];
    let lines = in_turn(&["/retry", "yes", "/retry"]);
    let (held, drawn, hints, _) = review("ask", steps, lines, "plan");
    held.unwrap();
    assert!(drawn.contains("FOUND ONE\n"), "{drawn}{hints}");
    assert!(hints.contains("no interrupted handoff to retry"), "{hints}");
    let sent = support::prompts(&to);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].last().unwrap(), "look");
}

#[test]
fn a_reviewer_cannot_approve_a_write_or_continue_after_losing_its_mode() {
    let checkout = Checkout::new();
    let to = checkout.0.join("to-review");
    let fake = turns(
        &to,
        opening_offering(with_modes("plan")),
        vec![vec![
            asks(
                "write",
                json!({"kind":"edit","title":"write a.txt","toolCallId":"edit"}),
            ),
            expect_all(&[r#""id":"write""#, r#""outcome":"cancelled""#]),
            update(
                "config_option_update",
                json!({"configOptions":with_modes("auto")}),
            ),
            expect(r#""method":"session/cancel""#),
        ]],
    );
    let (held, drawn, _, _) = chat_with_modes(
        &checkout,
        fake,
        vec![],
        in_turn(&["/reviewer look", "yes"]),
        Some(&configured()),
    );
    held.unwrap();
    assert!(
        drawn.contains("permission request declined during review"),
        "{drawn}"
    );
    assert!(drawn.contains("provider review mode lost"), "{drawn}");
    let read = std::fs::read_to_string(to).unwrap();
    assert!(read.contains("session/cancel"), "{read}");
    assert!(!read.contains("allow_once"));
}

#[test]
fn files_that_change_during_a_review_are_said_and_not_the_reviewers() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let came = with_other(
        &checkout,
        vec![
            vec![shell("echo two >a.txt"), chunk("FOUND ONE")],
            vec![chunk("FOUND TWO")],
        ],
        in_turn(&[
            "do it",
            "/reviewer @other look at it",
            "yes",
            "/changes",
            "/undo",
            "again",
        ]),
    );
    came.held.unwrap();
    let warns = "(⚠ files here changed while Other reviewed them. Check the findings against the current files.)\n\
                 (Files changed during review, source unknown: changed a.txt)\n";
    assert_eq!(came.drawn.matches(warns).count(), 1, "{}", came.drawn);
    assert!(
        came.hints
            .contains("(no turn in this chat has changed a file to put back)\n"),
        "{}",
        came.hints
    );
    assert!(!came.hints.contains("(this turn changed"), "{}", came.hints);
    assert!(came.sent[1][0].contains("Files changed during review, source unknown"));
    assert_eq!(checkout.read("a.txt").as_deref(), Some("two\n"));
}

// ⚠ A file that no snapshot could hold when the review began may have been there all
// along: that it is seen since is not told as a file that was added.
#[test]
fn a_file_that_came_into_sight_during_a_review_is_not_said_to_be_added() {
    use std::os::unix::fs::PermissionsExt;
    let checkout = Checkout::new();
    checkout.write("locked/a.txt", "one\n");
    let locked = checkout.work().join("locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o0)).unwrap();
    let opens = shell("/bin/chmod 755 locked; echo new >b.txt");
    let came = with_other(
        &checkout,
        vec![vec![opens, chunk("FOUND ONE")]],
        in_turn(&["/reviewer @other look at it", "yes"]),
    );
    came.held.unwrap();
    let told = "source unknown: added b.txt, 1 file that no snapshot covered before)\n";
    assert!(came.drawn.contains(told), "{}", came.drawn);
}

/// Holds a chat in which Fake changes a.txt, and b.txt comes from nobody known
/// while Other reviews that: what was shown beside it, and what Fake was sent.
fn built_and_reviewed(checkout: &Checkout, lines: &[&'static str]) -> (String, Vec<Vec<String>>) {
    checkout.write("a.txt", "one\n");
    let to = checkout.0.join("to-first");
    let builds = vec![edit("a.txt", Some("one\n"), "two\n"), chunk("DONE")];
    let fake = turns(&to, opening(), vec![builds, vec![chunk("DONE")]]);
    let finds = chunk("FOUND ONE\nDecision: keep a.txt");
    let other = turns(
        &checkout.0.join("to-other"),
        opening_as("Other", with_modes("plan")),
        vec![vec![shell("echo mine >b.txt"), finds]],
    );
    let (held, drawn, hints, _) = chat_with_modes(
        checkout,
        fake,
        vec![("other-acp", "Other", other)],
        in_turn(lines),
        Some(&configured()),
    );
    held.unwrap_or_else(|error| panic!("{error:#}: {drawn}{hints}"));
    (hints, support::prompts(&to))
}

// ⚠ What changed during a review by nobody known is no step of its undo: that goes
// to the turn before, and leaves it be. Nor is it told to others as something that
// came of the review's own turn.
#[test]
fn an_undo_after_a_review_goes_to_the_turn_before_it() {
    let checkout = Checkout::new();
    let (hints, sent) = built_and_reviewed(
        &checkout,
        &[
            "do it",
            "/reviewer @other look at it",
            "yes",
            "/undo",
            "yes",
            "/fake go on",
            "yes",
        ],
    );
    assert!(hints.contains("Fake's turn (\"do it\")"), "{hints}");
    assert_eq!(checkout.read("a.txt").as_deref(), Some("one\n"));
    assert_eq!(checkout.read("b.txt").as_deref(), Some("mine\n"));
    let told = &sent[1][0];
    for said in [
        "Files changed during review, source unknown: added b.txt",
        "said by Other · Alpha (#5): keep a.txt",
    ] {
        assert!(told.contains(said), "{said}\n{told}");
    }
    assert!(!told.contains("while Other worked"), "{told}");
}

// Nor does it end what was put back before the review: that can still be taken
// back, as after a change outside any turn.
#[test]
fn what_was_put_back_before_a_review_can_be_taken_back_after_it() {
    let checkout = Checkout::new();
    let (hints, _) = built_and_reviewed(
        &checkout,
        &[
            "do it",
            "/undo",
            "yes",
            "/reviewer @other look at it",
            "yes",
            "/redo",
            "yes",
        ],
    );
    assert_eq!(checkout.read("a.txt").as_deref(), Some("two\n"), "{hints}");
    assert_eq!(checkout.read("b.txt").as_deref(), Some("mine\n"));
}

// ⚠ Where no snapshot can be taken nothing tells whether files change during a
// review: that is said of each as it begins, once.
#[test]
fn that_nothing_watches_the_files_during_a_review_is_said() {
    let checkout = Checkout::plain();
    let came = with_other(
        &checkout,
        vec![vec![chunk("FOUND ONE")], vec![chunk("FOUND TWO")]],
        in_turn(&["do it", "/reviewer @other look at it", "yes", "again"]),
    );
    came.held.unwrap();
    let said = "(⚠ nothing here tells whether files change during the review: this folder is not \
                in a Git working tree)\n";
    assert_eq!(came.hints.matches(said).count(), 2, "{}", came.hints);
}

// ⚠ Of what changed during a review only what its agent itself reports, and the
// files hold, is its own to put back: that its mode did not prevent it is said.
// What else changed is no turn's, and /undo all does not offer it either.
#[test]
fn only_what_a_reviewer_reports_is_its_own_to_put_back() {
    let checkout = Checkout::new();
    for name in ["a.txt", "b.txt"] {
        checkout.write(name, "one\n");
    }
    let came = with_other(
        &checkout,
        vec![
            vec![
                edit("a.txt", Some("one\n"), "two\n"),
                shell("echo two >b.txt"),
                chunk("FOUND ONE"),
            ],
            vec![chunk("FOUND TWO")],
        ],
        in_turn(&[
            "do it",
            "/reviewer @other look at it",
            "yes",
            "/changes",
            "/undo all",
            "yes",
            "/undo all",
            "again",
        ]),
    );
    came.held.unwrap();
    for said in [
        "FOUND ONE\n(⚠ Other says it changed files here in its review, which its provider mode \
         was to prevent. Check the findings against the current files.)\n(Files changed during \
         review, source unknown: changed b.txt)\n",
        "(The developer undid Other · Alpha's review (\"look at it\") in the files, putting 1 file \
         back as before it: a.txt)\n",
    ] {
        assert!(came.drawn.contains(said), "{said}\n{}", came.drawn);
    }
    for said in [
        "(this turn changed 1 file; /changes shows it and /undo puts it back)\n",
        "Other · Alpha's review (\"look at it\") changed 1 file:\n  changed  a.txt  +1 -1\n\
         While it ran, 1 file changed in ways Other · Alpha did not report (a command it ran, \
         you, or another program may have changed them):\n  changed  b.txt  +1 -1\n",
        "To put back what Other · Alpha's review (\"look at it\") changed:\n  a.txt  goes back to \
         how it was\n? Put this file back? ",
        NOTHING_BACK,
    ] {
        assert!(came.hints.contains(said), "{said}\n{}", came.hints);
    }
    let told = &came.sent[1][0];
    for said in [
        "source unknown: changed b.txt\n",
        "/a.txt (by Other · Alpha; put back since)\n",
    ] {
        assert!(told.contains(said), "{said}\n{told}");
    }
    assert_eq!(checkout.read("a.txt").as_deref(), Some("one\n"));
    assert_eq!(checkout.read("b.txt").as_deref(), Some("two\n"));
}

const LARGE: &str = "the files here are more than 256 MiB together";

/// Puts more in `checkout` than a snapshot covers.
fn grows(checkout: &Checkout) {
    let made = std::fs::File::create(checkout.work().join("large.bin")).unwrap();
    made.set_len((1 << 28) + 1).unwrap();
}

/// What `/undo all` says where nothing is to be put back.
const NOTHING_BACK: &str = "(no turn in this chat has changed a file to put back)\n";

// ⚠ Where a snapshot is missing on one side of a review nothing says whether a
// file changed during it: that is said, and never that one did. What changed is
// told once a snapshot shows it, as of unknown source, and is not the reviewer's
// to put back.
#[test]
fn a_review_with_a_snapshot_on_one_side_alone_says_that_nothing_tells() {
    let changed = "files here changed while Other reviewed them";
    // None before it: the large file goes meanwhile.
    let checkout = Checkout::new();
    let came = with_other(
        &checkout,
        vec![vec![shell("/bin/rm large.bin"), chunk("FOUND ONE")]],
        vec![
            typing("> ", "do it"),
            then("> ", || {
                grows(&checkout);
                vec![line("/reviewer @other look at it")]
            }),
            typing("yes or no? ", "yes"),
            typing("> ", "/undo all"),
            ends(),
        ],
    );
    came.held.unwrap();
    let before =
        format!("(⚠ nothing here tells whether files change during the review: {LARGE})\n");
    assert_eq!(came.hints.matches(&before).count(), 1, "{}", came.hints);
    assert!(!came.drawn.contains(changed), "{}", came.drawn);
    assert!(came.hints.contains(NOTHING_BACK), "{}", came.hints);

    // None after it: the large file comes meanwhile.
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let large = checkout.work().join("large.bin");
    let grown = "/bin/dd if=/dev/null of=large.bin bs=1 seek=268435457 2>/dev/null";
    let came = with_other(
        &checkout,
        vec![
            vec![shell("echo two >a.txt"), shell(grown), chunk("FOUND ONE")],
            vec![chunk("FOUND TWO")],
        ],
        vec![
            typing("> ", "do it"),
            typing("> ", "/reviewer @other look at it"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                std::fs::remove_file(&large).unwrap();
                vec![line("/undo all")]
            }),
            typing("> ", "again"),
            ends(),
        ],
    );
    came.held.unwrap();
    let after = format!(
        "(⚠ nothing here tells whether files changed while Other reviewed them: {LARGE})\n"
    );
    assert_eq!(came.drawn.matches(&after).count(), 1, "{}", came.drawn);
    assert!(!came.drawn.contains(changed), "{}", came.drawn);
    assert!(
        !came.drawn.contains("no snapshot of the files here could"),
        "{}",
        came.drawn
    );
    let told = "Other's review (\"look at it\") ended with no snapshot of the files taken then; \
                since it began, by it or outside it: changed a.txt";
    assert!(
        came.drawn.contains(&format!("({told})\n")),
        "{}",
        came.drawn
    );
    assert!(came.sent[1][0].contains(told), "{:?}", came.sent);
    assert!(came.hints.contains(NOTHING_BACK), "{}", came.hints);
    assert_eq!(checkout.read("a.txt").as_deref(), Some("two\n"));
}

// ⚠ A chat that ended in the middle of a review tells what changed since that
// began, and of whom nothing says so: nor does its undo.
#[test]
fn what_changed_in_a_review_cut_short_is_not_the_reviewers() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let review = |steps: Vec<Step>, thens: Vec<Then<'_>>| {
        let mut fake = opening_offering(with_modes("plan"));
        fake.extend(steps);
        chat_with_modes(&checkout, fake, vec![], thens, Some(&configured()))
    };
    let (held, ..) = review(
        vec![prompt("look"), shell("echo two >a.txt"), Step::Exit(1)],
        vec![typing("> ", "/reviewer look"), typing("yes or no? ", "yes")],
    );
    held.unwrap_err();
    checkout.killed_in_its_turn();
    let (held, drawn, hints, _) = review(
        vec![Step::UntilInputCloses],
        in_turn(&["/changes", "/undo all", "/changes a.txt"]),
    );
    held.unwrap();
    let told = "(Fake's review (\"look\") never finished; since it began, by it or outside it: \
                changed a.txt)\n";
    assert!(drawn.contains(told), "{drawn}");
    assert!(hints.contains(NOTHING_BACK), "{hints}");
    for shown in [
        "Fake's review (\"look\") never finished; since it began, by it or outside it, 1 file \
         changed:\n  changed  a.txt  +1 -1\n/changes <file> shows how one changed; /undo puts \
         back only what an agent reported: nothing says who changed the rest during a review.\n",
        "Since Fake's review (\"look\") began, which never finished, by it or outside it:\n",
    ] {
        assert!(hints.contains(shown), "{shown}\n{hints}");
    }
    assert_eq!(checkout.read("a.txt").as_deref(), Some("two\n"));
}

// ⚠ That nothing watches the files is said before every review it is so for, once:
// also of one that was not sent before, in a chat reopened, and where snapshots
// have failed anew.
#[test]
fn a_review_that_nothing_watches_is_said_to_be_before_it_is_sent() {
    let said = "(⚠ nothing here tells whether files change during the review: ";
    let checkout = Checkout::plain();
    for lines in [
        &["/reviewer look", "no", "/reviewer look", "yes", "again"][..],
        &["look again", "yes", "again"],
    ] {
        let fake = turns(
            &checkout.0.join("to-review"),
            opening_offering(with_modes("plan")),
            vec![vec![chunk("ONE")], vec![chunk("TWO")]],
        );
        let answers = |line: &&&str| matches!(**line, "yes" | "no");
        let messages = lines.len() - lines.iter().filter(answers).count();
        let (held, _, hints, _) =
            chat_with_modes(&checkout, fake, vec![], in_turn(lines), Some(&configured()));
        held.unwrap();
        assert_eq!(hints.matches(said).count(), messages, "{hints}");
        // The person knows as they are asked.
        let (warned, asked) = (hints.find(said), hints.find("? Send it to Fake"));
        assert!(warned < asked, "{hints}");
    }

    let checkout = Checkout::new();
    let large = checkout.work().join("large.bin");
    let fake = turns(
        &checkout.0.join("to-review"),
        opening_offering(with_modes("plan")),
        vec![vec![chunk("ONE")], vec![chunk("TWO")], vec![chunk("THREE")]],
    );
    let lines = vec![
        then("> ", || {
            grows(&checkout);
            vec![line("/reviewer look")]
        }),
        typing("yes or no? ", "yes"),
        then("> ", || {
            std::fs::remove_file(&large).unwrap();
            vec![line("two")]
        }),
        then("> ", || {
            grows(&checkout);
            vec![line("three")]
        }),
        ends(),
    ];
    let (held, _, hints, _) = chat_with_modes(&checkout, fake, vec![], lines, Some(&configured()));
    held.unwrap();
    assert_eq!(hints.matches(said).count(), 2, "{hints}");
}

// ⚠ Also where snapshots fail while the person is asked, and before a review that
// was cut short is tried again.
#[test]
fn that_nothing_watches_is_said_after_the_question_and_on_a_retry_too() {
    let said = "(⚠ nothing here tells whether files change during the review: ";
    let review = |checkout: &Checkout, answer: Vec<Step>, lines: Vec<Then<'_>>| {
        let mut fake = opening_offering(with_modes("plan"));
        fake.push(expect(r#""method":"session/prompt""#));
        fake.extend(answer);
        chat_with_modes(checkout, fake, vec![], lines, Some(&configured()))
    };
    let answers = || vec![chunk("ONE"), done(3, "end_turn"), Step::UntilInputCloses];
    let where_said = |hints: &str, asked: &str| {
        assert_eq!(hints.matches(said).count(), 1, "{hints}");
        hints.find(said).cmp(&hints.find(asked))
    };

    let checkout = Checkout::new();
    let lines = vec![
        typing("> ", "/reviewer look"),
        then("yes or no? ", || {
            grows(&checkout);
            vec![line("yes")]
        }),
        ends(),
    ];
    let (held, _, hints, _) = review(&checkout, answers(), lines);
    held.unwrap();
    assert!(where_said(&hints, "? Send it to Fake").is_gt(), "{hints}");

    let checkout = Checkout::plain();
    let lines = vec![typing("> ", "/reviewer look"), typing("yes or no? ", "yes")];
    let (held, ..) = review(&checkout, vec![Step::Exit(1)], lines);
    held.unwrap_err();
    checkout.killed_in_its_turn();
    let (held, _, hints, _) = review(&checkout, answers(), in_turn(&["/retry", "yes"]));
    held.unwrap();
    assert!(where_said(&hints, "? Send this to Fake").is_lt(), "{hints}");
}

// A chat that only reads shares its folder with another that does, and waits
// for one that works there.
#[test]
fn a_review_shares_the_folder_with_other_reviews_alone() {
    let checkout = Checkout::new();
    let folder = std::fs::File::open(checkout.work()).unwrap();
    let other = |came: &Came| {
        came.hints
            .contains("another chat is at work in this folder")
    };
    let review = || vec![vec![chunk("FOUND ONE")]];
    folder.try_lock_shared().unwrap();
    let came = with_other(
        &checkout,
        review(),
        in_turn(&["/reviewer @other look at it", "yes"]),
    );
    came.held.as_ref().unwrap();
    assert_eq!(came.sent.len(), 1);
    assert!(!other(&came), "{}", came.hints);
    // The same chat reopened, the folder being worked in.
    folder.unlock().unwrap();
    folder.try_lock().unwrap();
    let came = with_other(
        &checkout,
        review(),
        vec![
            typing("> ", "/reviewer @other look at it"),
            then("Ctrl-C stops waiting)\n", || {
                folder.unlock().unwrap();
                vec![]
            }),
            typing("yes or no? ", "yes"),
            ends(),
        ],
    );
    came.held.as_ref().unwrap();
    assert!(other(&came), "{}", came.hints);
    assert_eq!(came.sent.len(), 1);
}
