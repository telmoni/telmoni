//! A chat reopened, or an agent started again in it: each agent goes on in the
//! session it had where it can, and is sent what it needs where it cannot.

use super::notes::{ends, in_turn};
use super::*;

/// How a stand-in opens a session again that it had.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Can {
    /// In v1, by `session/resume`.
    Resume,
    /// In v1, by `session/load`, telling what was said there first.
    Load,
    /// In v2, where every agent can.
    V2,
    /// It cannot.
    No,
}

impl Can {
    /// A stand-in called `title` that agrees on its version and says so.
    fn starts(self, title: &str) -> [Step; 2] {
        if self == Self::V2 {
            let [offer, answer, ..] = <[Step; 4]>::try_from(opening_v2(title)).ok().unwrap();
            return [offer, answer];
        }
        let can = match self {
            Self::Resume => json!({ "sessionCapabilities": { "resume": {} } }),
            Self::Load => json!({ "loadSession": true }),
            _ => json!({}),
        };
        [
            expect(r#""method":"initialize""#),
            Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": {
                "protocolVersion": 1, "agentCapabilities": can,
                "agentInfo": { "name": "fake", "title": title, "version": "1.0" },
            }})),
        ]
    }

    /// Its answer, `result` or an error, to being asked for the session it
    /// had: what it tells of that before goes ahead.
    fn asked_again(self, result: serde_json::Value) -> Vec<Step> {
        let method = match self {
            Self::Load => r#""method":"session/load""#,
            _ => r#""method":"session/resume""#,
        };
        let mut steps = vec![expect_all(&[
            method,
            r#""sessionId":"s1""#,
            r#""cwd":"#,
            r#""mcpServers":[]"#,
        ])];
        if self == Self::Load {
            steps.extend([
                update(
                    "user_message_chunk",
                    json!({ "content": { "type": "text", "text": "OLD WORDS" } }),
                ),
                chunk("OLD WORDS"),
                reports("old.txt", None, "OLD WORDS\n"),
                update("usage_update", json!({ "used": 40, "size": 100 })),
            ]);
        }
        let mut answer = json!({ "jsonrpc": "2.0", "id": 2 });
        let key = if result.get("code").is_some() {
            "error"
        } else {
            "result"
        };
        answer[key] = result;
        steps.push(Step::Send(answer));
        steps
    }

    /// A turn on the prompt `id`: `did`, then its end.
    fn turn(self, id: u64, mut did: Vec<Step>) -> Vec<Step> {
        let mut steps = vec![expect(r#""method":"session/prompt""#)];
        if self != Self::V2 {
            steps.append(&mut did);
            steps.push(done(id, "end_turn"));
            return steps;
        }
        steps.extend([taken(id, &format!("u{id}")), state("running", None)]);
        steps.append(&mut did);
        steps.push(state("idle", Some("end_turn")));
        steps
    }
}

/// The new session a stand-in opens as the request `id`.
fn opens(id: u64) -> [Step; 2] {
    [
        expect(r#""method":"session/new""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "s1" } })),
    ]
}

/// The steps of `parts`, one after another, all that comes kept in `kept`,
/// until its input closes.
fn all(kept: PathBuf, parts: Vec<Vec<Step>>) -> Vec<Step> {
    let mut steps = vec![Step::Keep(kept)];
    steps.extend(parts.into_iter().flatten());
    steps.push(Step::UntilInputCloses);
    steps
}

/// The methods of what is kept in `file`, but for the first.
fn methods(file: &std::path::Path) -> Vec<String> {
    let kept = support::kept(file);
    let methods = kept.iter().skip(1).filter_map(|one| one["method"].as_str());
    methods.map(str::to_owned).collect()
}

/// Leaves only the start of the first line of the chat's record that holds
/// `what`.
fn damages(checkout: &Checkout, what: &str) {
    let record = checkout.0.join("chats/one.jsonl");
    let rows = std::fs::read_to_string(&record).unwrap();
    let mut rows: Vec<&str> = rows.lines().collect();
    let at = rows.iter().position(|row| row.contains(what)).unwrap();
    rows[at] = "{\"at\":";
    std::fs::write(&record, rows.join("\n") + "\n").unwrap();
}

// An agent can say how full its context is once its turn is over: a chat
// reopened knows that too, and not what it said before.
#[test]
fn what_an_agent_says_last_of_its_context_is_what_is_kept() {
    let checkout = Checkout::new();
    let can = Can::Resume;
    let fills = |used: u64| update("usage_update", json!({ "used": used, "size": 1000 }));
    let first = all(
        checkout.0.join("first"),
        vec![
            can.starts("Fake").into(),
            opens(2).into(),
            can.turn(3, vec![fills(250), chunk("FIRST")]),
        ],
    );
    let lines = vec![
        typing("> ", "one"),
        then("> ", || vec![said(0, fills(850)), line("/usage")]),
        ends(),
    ];
    let (held, _, hints, _) = chat_in(&checkout, first, lines);
    held.unwrap();
    assert!(hints.contains("150 left"), "{hints}");
    let again = all(
        checkout.0.join("again"),
        vec![can.starts("Fake").into(), can.asked_again(json!({}))],
    );
    let (held, _, hints, _) = chat_in(&checkout, again, in_turn(&["/usage"]));
    held.unwrap();
    assert!(
        hints.contains("context: 850 of 1.0k tokens, 150 left, said before"),
        "{hints}"
    );
}

// A session kept closed for what was excluded is opened again once that is
// included, and what its agent said of its context is known with it.
#[test]
fn what_is_included_again_brings_the_context_of_its_session_back() {
    let checkout = Checkout::new();
    let can = Can::Resume;
    let fills = update("usage_update", json!({ "used": 250, "size": 1000 }));
    let quiet = |kept: &str| {
        all(
            checkout.0.join(kept),
            vec![Can::No.starts("Fake").into(), opens(2).into()],
        )
    };
    let chat = |kept: &str, other: Vec<Vec<Step>>, lines: &[&'static str]| {
        let other = all(checkout.0.join(format!("{kept}-other")), other);
        let seconds = vec![("other-acp", "Other", other)];
        let (held, _, hints, _) = chat_in_among(&checkout, quiet(kept), seconds, in_turn(lines));
        held.unwrap();
        hints
    };
    let first = vec![
        can.starts("Other").into(),
        opens(2).into(),
        can.turn(3, vec![fills, chunk("SAID")]),
    ];
    chat("first", first, &["/other one"]);
    let hints = chat("second", Vec::new(), &["/exclude 1 @other", "/usage"]);
    assert!(!hints.contains("context: "), "{hints}");
    let third = vec![
        can.starts("Other").into(),
        can.asked_again(json!({})),
        can.turn(3, vec![chunk("MORE")]),
    ];
    let lines = ["/include 1 @other", "/other more", "/usage"];
    let hints = chat("third", third, &lines);
    assert!(hints.contains("750 left"), "{hints}");
    let hints = chat("last", Vec::new(), &["/usage"]);
    assert!(hints.contains("750 left"), "{hints}");
}

// An agent's own command that is tried again goes alone in the session opened
// again too, or in the new one of an agent that can open none again: it has said
// there what its commands are. What it missed goes with the next message.
#[test]
fn a_command_tried_again_goes_alone_in_the_session_opened_again() {
    for can in [Can::Resume, Can::No] {
        let checkout = Checkout::new();
        let commands = json!({ "availableCommands": [{ "name": "compact", "description": "x" }] });
        let commands = || update("available_commands_update", commands.clone());
        let fake = vec![
            can.starts("Fake").into(),
            opens(2).into(),
            can.turn(3, vec![chunk("ONE")]),
            can.turn(4, vec![chunk("THREE")]),
        ];
        let other = vec![
            can.starts("Other").into(),
            opens(2).into(),
            vec![commands()],
            can.turn(3, vec![chunk("TWO")]),
            vec![expect(r#""text":"/compact""#), Step::Exit(1)],
        ];
        let (held, _, _, _) = chat_in_among(
            &checkout,
            all(checkout.0.join("fake-1"), fake),
            vec![("other-acp", "Other", all(checkout.0.join("other-1"), other))],
            in_turn(&[
                "one",
                "/other two",
                "yes",
                "/fake three",
                "yes",
                "/other /compact",
            ]),
        );
        held.unwrap();

        let to = checkout.0.join("other-2");
        let again = || match can {
            Can::No => opens(2).into(),
            _ => can.asked_again(json!({})),
        };
        let other = vec![
            can.starts("Other").into(),
            again(),
            vec![commands()],
            can.turn(3, vec![chunk("smaller")]),
            can.turn(4, vec![chunk("FOUR")]),
        ];
        let (held, _, hints, _) = chat_in_among(
            &checkout,
            all(
                checkout.0.join("fake-2"),
                vec![can.starts("Fake").into(), again()],
            ),
            // Known by this until it says itself what it is called.
            vec![("other-acp", "other", all(to.clone(), other))],
            in_turn(&["/retry", "yes", "four", "yes"]),
        );
        held.unwrap_or_else(|why| panic!("{can:?}: {why:#}\n{hints}"));
        let asked = "? Send this to Other? yes sends it; no cancels the retry\n";
        assert!(hints.contains(asked), "{can:?}: {hints}");
        let sent = support::prompts(&to);
        assert_eq!(sent[0], ["/compact"], "{can:?}: {hints}");
        let [missed, message] = sent[1].as_slice() else {
            panic!("{can:?}: {sent:?}");
        };
        assert_eq!(message, "four");
        assert!(missed.contains("> THREE\n"), "{can:?}: {missed}");
        assert_eq!(missed.contains("> TWO\n"), can == Can::No, "{missed}");
    }
}

// ⚠ A damaged record no longer says which message was excluded, nor how much a
// session knows: nothing said before is told, until the person says it may be.
#[test]
fn a_damaged_record_tells_no_agent_what_may_have_been_excluded() {
    let can = Can::Resume;
    let checkout = Checkout::new();
    let steps = all(
        checkout.0.join("first"),
        vec![
            can.starts("Fake").into(),
            opens(2).into(),
            can.turn(3, vec![chunk("one")]),
            can.turn(4, vec![chunk("the SECRET")]),
        ],
    );
    let lines = in_turn(&[
        "first",
        "second",
        "/exclude 4 @other",
        "/note decision: tabs",
    ]);
    let never = vec![("other-acp", "Other", vec![])];
    let (held, _, _, _) = chat_in_among(&checkout, steps, never, lines);
    held.unwrap();
    // The first message's line is lost: what was the fourth is the third now.
    damages(&checkout, r#""text":"first""#);

    let to = checkout.0.join("other");
    let fake = all(
        checkout.0.join("again"),
        vec![can.starts("Fake").into(), opens(2).into()],
    );
    let other = all(
        to.clone(),
        vec![
            can.starts("Other").into(),
            opens(2).into(),
            can.turn(3, vec![chunk("so")]),
            can.turn(4, vec![chunk("so")]),
        ],
    );
    let (held, drawn, hints, _) = chat_in_among(
        &checkout,
        fake,
        vec![("other-acp", "Other", other)],
        in_turn(&[
            "/other go on",
            "/include 1-3",
            "/other and now",
            "yes",
            "/brief other",
        ]),
    );
    held.unwrap();
    assert!(
        drawn.contains(
            "of this chat's record is damaged: it may have said that a message is kept from an \
             agent. All that was said before is kept from every agent now: /include 1-4 lets them"
        ),
        "{drawn}"
    );
    // There is nothing to show for a yes, then; what is let through again is
    // shown with the next message, and goes with it.
    let prompts = support::prompts(&to);
    assert_eq!(prompts[0], ["go on"]);
    assert!(prompts[1][0].contains("> the SECRET"), "{prompts:?}");
    assert!(
        hints.contains("(#1, #2 and #3 can go to every agent again"),
        "{hints}"
    );
}

// ⚠ Nor is one opened again that holds what was excluded while its agent was
// here, or may: it was sent that in a turn that nothing says the end of.
#[test]
fn a_session_that_may_have_what_is_excluded_is_not_opened_again() {
    let can = Can::Resume;
    for cut_short in [false, true] {
        let checkout = Checkout::new();
        let fake = all(
            checkout.0.join("fake-1"),
            vec![
                can.starts("Fake").into(),
                opens(2).into(),
                can.turn(3, vec![chunk("so")]),
            ],
        );
        let does = match cut_short {
            true => vec![expect(r#""method":"session/prompt""#), Step::Exit(1)],
            false => can.turn(3, vec![chunk("seen")]),
        };
        let other = all(
            checkout.0.join("other-1"),
            vec![can.starts("Other").into(), opens(2).into(), does],
        );
        let (held, _, hints, _) = chat_in_among(
            &checkout,
            fake,
            vec![("other-acp", "Other", other)],
            in_turn(&["the SECRET", "/other second", "yes", "/exclude 1 @other"]),
        );
        held.unwrap();
        let says = match cut_short {
            true => {
                "(Other had some of that in the session it had here: it gets a new one, without \
                 it)\n"
            }
            false => {
                "(⚠ Other already has some of that in its session here, which cannot be taken \
                 back: it gets a new one once it is started again)\n"
            }
        };
        assert!(hints.contains(says), "{hints}");

        let to = checkout.0.join("other-2");
        let other = vec![
            can.starts("Other").into(),
            opens(2).into(),
            can.turn(3, vec![chunk("so")]),
        ];
        let fake = all(
            checkout.0.join("fake-2"),
            vec![can.starts("Fake").into(), can.asked_again(json!({}))],
        );
        let (held, _, _, _) = chat_in_among(
            &checkout,
            fake,
            vec![("other-acp", "Other", all(to.clone(), other))],
            in_turn(&["/other go on", "yes"]),
        );
        held.unwrap();
        assert_eq!(methods(&to), ["session/new", "session/prompt"]);
        let told = support::prompts(&to).concat().concat();
        assert!(!told.contains("SECRET"), "{told}");
        assert!(told.contains("(1 message left out here"), "{told}");
    }
}
