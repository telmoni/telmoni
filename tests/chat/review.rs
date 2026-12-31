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

// ⚠ Where no snapshot can be taken nothing tells whether files change during a
// review: that is said as it begins, once.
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
    assert_eq!(came.hints.matches(said).count(), 1, "{}", came.hints);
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
