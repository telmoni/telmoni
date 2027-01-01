//! A chat reopened, or an agent started again in it: each agent goes on in the
//! session it had where it can, and is sent what it needs where it cannot.

use super::notes::{ends, in_turn, part};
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

/// A checkout in which Fake, which `can` open a session again, has answered
/// one message.
fn held_once(can: Can) -> Checkout {
    let checkout = Checkout::new();
    let steps = all(
        checkout.0.join("first"),
        vec![
            can.starts("Fake").into(),
            opens(2).into(),
            can.turn(3, vec![says_so(can, "FIRST ANSWER")]),
        ],
    );
    let (held, _, _, _) = chat_in(&checkout, steps, in_turn(&["the first question"]));
    held.unwrap();
    checkout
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

/// An agent's words, in the shape of its version.
fn says_so(can: Can, text: &str) -> Step {
    match can {
        Can::V2 => says("a1", text),
        _ => chunk(text),
    }
}

// A chat reopened goes on in the session its agent had, in either version: it
// is sent nothing it has, only what was typed, and what it tells again of that
// session is not drawn or kept once more.
#[test]
fn an_agent_goes_on_in_the_session_it_had() {
    for can in [Can::Resume, Can::Load, Can::V2] {
        let checkout = held_once(can);
        let to = checkout.0.join("again");
        let steps = all(
            to.clone(),
            vec![
                can.starts("Fake").into(),
                can.asked_again(json!({})),
                can.turn(3, vec![says_so(can, "SECOND ANSWER")]),
            ],
        );
        let lines = in_turn(&["the second question", "/usage", "/thread"]);
        let (held, drawn, hints, record) = chat_in(&checkout, steps, lines);
        held.unwrap();
        let method = match can {
            Can::Load => "session/load",
            _ => "session/resume",
        };
        assert_eq!(methods(&to), [method, "session/prompt"], "{can:?}");
        assert_eq!(support::prompts(&to), [["the second question"]], "{can:?}");
        assert!(
            drawn.ends_with(
                "[Fake]\nFIRST ANSWER\n(Fake goes on in the session it had here)\nSECOND ANSWER\n"
            ),
            "{can:?}: {drawn}"
        );
        assert!(!drawn.contains("OLD WORDS") && !record.contains("OLD WORDS"));
        assert!(
            hints.contains(
                "#1 you to Fake: the first question\n#2 Fake: FIRST ANSWER\n\
                 #3 you to Fake: the second question\n#4 Fake: SECOND ANSWER\n"
            ),
            "{can:?}: {hints}"
        );
        // How the session is now is heard all the same.
        let context = hints.contains("context: 40 of 100 tokens, 60 left");
        assert_eq!(context, can == Can::Load, "{hints}");
    }
}

// How much context an agent has left is known as soon as its chat is reopened,
// where it goes on in the session it said that of: before it says so again.
// Of a session that is new nothing is told.
#[test]
fn the_context_an_agent_has_left_is_known_in_a_chat_reopened() {
    for can in [Can::Resume, Can::V2, Can::No] {
        let checkout = Checkout::new();
        let fills = |used: u64| update("usage_update", json!({ "used": used, "size": 1000 }));
        let first = vec![
            can.starts("Fake").into(),
            opens(2).into(),
            can.turn(3, vec![fills(300), says_so(can, "FIRST")]),
        ];
        let first = all(checkout.0.join("first"), first);
        chat_in(&checkout, first, in_turn(&["one"])).0.unwrap();

        let opened = match can {
            Can::No => opens(2).into(),
            _ => can.asked_again(json!({})),
        };
        let again = vec![
            can.starts("Fake").into(),
            opened,
            can.turn(3, vec![fills(450), says_so(can, "SECOND")]),
        ];
        let again = all(checkout.0.join("again"), again);
        let mut lines = vec!["/usage", "two"];
        if can == Can::No {
            lines.push("yes");
        }
        lines.push("/usage");
        let (held, _, hints, _) = chat_in(&checkout, again, in_turn(&lines));
        held.unwrap();
        let before = "Fake: no turn has ended yet\n    context: 300 of 1.0k tokens, 700 left, said \
                      before this chat was reopened\n";
        assert_eq!(hints.contains(before), can != Can::No, "{can:?}: {hints}");
        let none = "(no agent has said anything of its use since this chat was reopened)";
        assert_eq!(hints.contains(none), can == Can::No, "{can:?}: {hints}");
        let now = "    context: 450 of 1.0k tokens, 550 left\n";
        assert!(hints.contains(now), "{can:?}: {hints}");
    }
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

// What an agent told of its context goes with the session it loses, also where
// it can open no other; the tokens it used since stay counted. The next chat
// does not take that session for one it can open.
#[test]
fn a_lost_session_takes_its_context_along_and_no_tokens() {
    for opens_another in [true, false] {
        let checkout = Checkout::new();
        let can = Can::Resume;
        let fills = update("usage_update", json!({ "used": 250, "size": 1000 }));
        let first = all(
            checkout.0.join("first"),
            vec![
                can.starts("Fake").into(),
                opens(2).into(),
                can.turn(3, vec![fills, chunk("FIRST")]),
            ],
        );
        chat_in(&checkout, first, in_turn(&["one"])).0.unwrap();
        let fails = |id: u64, code: i64| {
            Step::Send(json!({ "jsonrpc": "2.0", "id": id,
                "error": { "code": code, "message": "no" } }))
        };
        let used = json!({ "totalTokens": 60, "inputTokens": 50, "outputTokens": 10 });
        let prompted = || expect(r#""method":"session/prompt""#);
        let another = match opens_another {
            true => opens(5).into(),
            false => vec![expect(r#""method":"session/new""#), fails(5, -32603)],
        };
        let again = all(
            checkout.0.join("again"),
            vec![
                can.starts("Fake").into(),
                can.asked_again(json!({})),
                vec![
                    prompted(),
                    chunk("SECOND"),
                    ended_using(3, "end_turn", used),
                ],
                vec![prompted(), fails(4, -32002)],
                another,
            ],
        );
        let lines = in_turn(&["two", "/usage", "three", "/usage"]);
        let (held, drawn, hints, _) = chat_in(&checkout, again, lines);
        held.unwrap();
        assert!(drawn.contains("lost its session"), "{drawn}");
        assert_eq!(hints.matches("    context: ").count(), 1, "{hints}");
        assert_eq!(
            hints.matches("Fake: 60 tokens in 1 turn").count(),
            2,
            "{hints}"
        );

        let to = checkout.0.join("last");
        let last = all(to.clone(), vec![can.starts("Fake").into(), opens(2).into()]);
        let (held, _, hints, _) = chat_in(&checkout, last, in_turn(&["/usage"]));
        held.unwrap();
        assert_eq!(methods(&to), ["session/new"]);
        assert!(!hints.contains("context: "), "{hints}");
    }
}

// An update can leave out what has not changed, or take back what was said: it
// means in a session opened again what it means in one that was never closed.
#[test]
fn what_an_update_of_its_context_leaves_out_is_as_its_agent_last_said() {
    for can in [Can::Resume, Can::V2] {
        for (says, left) in [
            (json!({ "used": 850 }), Some("150 left")),
            (
                json!({ "cost": { "amount": 1, "currency": "USD" } }),
                Some("750 left"),
            ),
            (json!({ "used": null }), None),
        ] {
            let checkout = Checkout::new();
            let fills = |said: &serde_json::Value| update("usage_update", said.clone());
            let first = all(
                checkout.0.join("first"),
                vec![
                    can.starts("Fake").into(),
                    opens(2).into(),
                    can.turn(3, vec![fills(&json!({ "used": 250, "size": 1000 }))]),
                ],
            );
            chat_in(&checkout, first, in_turn(&["one"])).0.unwrap();
            let again = |kept: &str, did: Vec<Step>, lines: &[&'static str]| {
                let parts = vec![
                    can.starts("Fake").into(),
                    can.asked_again(json!({})),
                    can.turn(3, did),
                ];
                let steps = all(checkout.0.join(kept), parts);
                let (held, _, hints, _) = chat_in(&checkout, steps, in_turn(lines));
                held.unwrap();
                hints
            };
            let hints = again("second", vec![fills(&says)], &["two", "/usage"]);
            let told = |hints: &str| match left {
                Some(left) => hints.contains(left),
                None => !hints.contains("context: "),
            };
            assert!(told(&hints), "{can:?} {says}: {hints}");
            // A turn that says nothing of it changes nothing.
            let hints = again("third", Vec::new(), &["/usage", "quiet", "/usage"]);
            assert!(told(&hints), "{can:?} {says}, reopened: {hints}");
            // What it took back alone is gone: the size still stands.
            let hints = again(
                "last",
                vec![fills(&json!({ "used": 600 }))],
                &["three", "/usage"],
            );
            assert!(hints.contains("400 left"), "{can:?} {says}: {hints}");
        }
    }
}

// Nothing of the context of a session that is gone is told in the next chat:
// one lost as the chat ends, one whose agent opens none again by now, and one
// that it told of before it refused to open it. ⚠ The next has the same name.
#[test]
fn the_context_of_a_session_that_is_gone_is_told_in_no_later_chat() {
    let can = Can::Resume;
    let fills = |used: u64| update("usage_update", json!({ "used": used, "size": 1000 }));
    let resumes = || expect(r#""method":"session/resume""#);
    let prompted = || expect(r#""method":"session/prompt""#);
    let typed = in_turn;
    let leaves = || {
        let two = then("> ", || vec![line("two"), Event::InputClosed]);
        vec![two]
    };
    let lost = vec![
        can.starts("Fake").into(),
        can.asked_again(json!({})),
        vec![prompted(), refused(3, -32002, "no such session")],
    ];
    let unable = vec![
        Can::No.starts("Fake").into(),
        opens(2).into(),
        Can::No.turn(3, vec![chunk("SECOND")]),
    ];
    let told = vec![
        can.starts("Fake").into(),
        vec![resumes(), fills(800), refused(2, -32603, "no")],
        opens(3).into(),
        can.turn(4, vec![chunk("SECOND")]),
    ];
    for (case, second, thens) in [
        ("lost", lost, leaves()),
        ("unable", unable, typed(&["/usage", "two", "yes", "/usage"])),
        ("refused", told, typed(&["/usage", "two", "yes", "/usage"])),
    ] {
        let checkout = Checkout::new();
        let first = all(
            checkout.0.join("first"),
            vec![
                can.starts("Fake").into(),
                opens(2).into(),
                can.turn(3, vec![fills(250), chunk("FIRST")]),
            ],
        );
        chat_in(&checkout, first, in_turn(&["one"])).0.unwrap();
        let second = all(checkout.0.join("second"), second);
        let (held, drawn, hints, record) = chat_in(&checkout, second, thens);
        held.unwrap();
        assert!(!(drawn + &hints).contains("left"), "{case}: {hints}");
        assert!(!record.contains(r#""used":800"#), "{case}: {record}");
        // Whoever is in the next chat.
        let quiet = vec![Can::No.starts("Third").into(), opens(2).into()];
        let quiet = all(checkout.0.join("third"), quiet);
        let (held, _, hints, _) = chat_in(&checkout, quiet, in_turn(&["/usage"]));
        held.unwrap();
        assert!(!hints.contains("context: "), "{case}: {hints}");
    }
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

// Nothing is told of the context of an agent that gets its session back no more:
// as it was refused, with no other one opened, or as it has what is excluded.
#[test]
fn the_context_of_a_session_that_cannot_be_opened_again_is_not_told() {
    for refused_both in [true, false] {
        let checkout = Checkout::new();
        let can = Can::Resume;
        let fills = update("usage_update", json!({ "used": 250, "size": 1000 }));
        let quiet = |kept: &str| {
            all(
                checkout.0.join(kept),
                vec![Can::No.starts("Fake").into(), opens(2).into()],
            )
        };
        let other = all(
            checkout.0.join("other"),
            vec![
                can.starts("Other").into(),
                opens(2).into(),
                can.turn(3, vec![fills, chunk("SAID")]),
            ],
        );
        let seconds = vec![("other-acp", "Other", other)];
        let lines = in_turn(&["/other one"]);
        let (held, _, _, _) = chat_in_among(&checkout, quiet("first"), seconds, lines);
        held.unwrap();
        let fails = |id: u64| refused(id, -32603, "no");
        let mut steps: Vec<Step> = can.starts("Other").into();
        steps.extend([expect(r#""method":"session/resume""#), fails(2)]);
        steps.extend([expect(r#""method":"session/new""#), fails(3)]);
        let other = all(checkout.0.join("again"), vec![steps]);
        let does = match refused_both {
            true => "/other two",
            false => "/exclude 1 @other",
        };
        let seconds = vec![("other-acp", "Other", other)];
        let lines = in_turn(&["/usage", does, "/usage"]);
        let (held, _, hints, _) = chat_in_among(&checkout, quiet("second"), seconds, lines);
        held.unwrap();
        assert_eq!(hints.matches("750 left").count(), 1, "{does}: {hints}");
    }
}

#[test]
fn a_session_knows_its_late_reply_even_after_reopening() {
    for exclude in [false, true] {
        let checkout = Checkout::new();
        let can = Can::Resume;
        let steps = all(
            checkout.0.join("first"),
            vec![
                can.starts("Fake").into(),
                opens(2).into(),
                can.turn(3, vec![chunk("answered")]),
            ],
        );
        let mut lines = vec![
            typing("> ", "start"),
            then("> ", || {
                vec![said(0, chunk("late answer\n")), line("/thread")]
            }),
        ];
        if exclude {
            lines.push(typing("> ", "/exclude 3 @fake"));
        }
        lines.push(ends());
        let (held, _, _, record) = chat_in(&checkout, steps, lines);
        held.unwrap();
        assert!(record.contains("late answer"), "{record}");

        let to = checkout.0.join("again");
        let (open, lines) = if exclude {
            (opens(2).into(), in_turn(&["continue", "yes"]))
        } else {
            (can.asked_again(json!({})), in_turn(&["continue"]))
        };
        let steps = all(
            to.clone(),
            vec![
                can.starts("Fake").into(),
                open,
                can.turn(3, vec![chunk("ok")]),
            ],
        );
        let (held, _, _, _) = chat_in(&checkout, steps, lines);
        held.unwrap();
        let prompts = support::prompts(&to);
        if exclude {
            assert_eq!(methods(&to), ["session/new", "session/prompt"]);
            assert!(prompts[0][0].contains("answered"));
            assert!(!prompts.concat().concat().contains("late answer"));
        } else {
            assert_eq!(methods(&to), ["session/resume", "session/prompt"]);
            assert_eq!(prompts, [["continue"]]);
        }
    }
}

#[test]
fn an_agent_learns_once_of_unreported_changes_during_its_own_turn() {
    for reopen in [false, true] {
        let checkout = Checkout::new();
        checkout.write("existing.txt", "old\n");
        checkout.write("removed.txt", "old\n");
        let can = Can::Resume;
        let mut steps = vec![
            can.starts("Fake").into(),
            opens(2).into(),
            can.turn(
                3,
                vec![
                    edit("reported.txt", None, "reported\n"),
                    shell("echo new >added.txt; echo new >existing.txt; rm removed.txt"),
                    chunk("original answer"),
                ],
            ),
        ];
        let mut lines = vec!["original question"];
        let next = if reopen {
            let first = all(checkout.0.join("first"), steps);
            chat_in(&checkout, first, in_turn(&lines)).0.unwrap();
            steps = vec![can.starts("Fake").into(), can.asked_again(json!({}))];
            lines.clear();
            3
        } else {
            4
        };
        steps.push(can.turn(next, vec![chunk("ok")]));
        steps.push(can.turn(next + 1, vec![chunk("ok")]));
        lines.extend(["/brief @fake", "continue", "again"]);
        let to = checkout.0.join("kept");
        let (held, _, hints, _) = chat_in(&checkout, all(to.clone(), steps), in_turn(&lines));
        held.unwrap();
        let prompts = support::prompts(&to);
        let [.., follow, again] = prompts.as_slice() else {
            panic!("{prompts:?}")
        };
        let [told, message] = follow.as_slice() else {
            panic!("{prompts:?}")
        };
        assert_eq!(message, "continue");
        for change in [
            "added added.txt",
            "changed existing.txt",
            "deleted removed.txt",
        ] {
            let change = format!("{change} (while Fake worked)");
            assert!(hints.contains(&change), "{hints}");
            assert_eq!(told.matches(&change).count(), 1, "{told}");
        }
        for known in ["original question", "original answer", "reported.txt"] {
            assert!(!told.contains(known), "{told}");
        }
        assert_eq!(again, &["again"]);
    }
}

// What came to be since that session was left goes with the next message, and
// that alone.
#[test]
fn an_agent_is_told_what_changed_while_its_session_was_closed() {
    let checkout = held_once(Can::Resume);
    checkout.write("by-hand.txt", "mine\n");
    let to = checkout.0.join("again");
    let steps = all(
        to.clone(),
        vec![
            Can::Resume.starts("Fake").into(),
            Can::Resume.asked_again(json!({})),
            Can::Resume.turn(3, vec![chunk("ok")]),
        ],
    );
    let (held, _, _, _) = chat_in(&checkout, steps, in_turn(&["go on"]));
    held.unwrap();
    let prompts = support::prompts(&to);
    let [told, message] = prompts[0].as_slice() else {
        panic!("{prompts:?}");
    };
    assert_eq!(message, "go on");
    assert!(told.contains("by-hand.txt"), "{told}");
    assert!(
        told.contains("What happened since you last spoke, in order:\n- #3 "),
        "{told}"
    );
    for known in ["the first question", "FIRST ANSWER"] {
        assert!(!told.contains(known), "{told}");
    }
}

// Where the session cannot be opened again, or the agent can open none, a new
// one is sent the history it needs, shown for a yes first; and why is said.
#[test]
fn a_session_that_cannot_be_opened_is_followed_by_one_with_the_history() {
    let gone = json!({ "code": -32002, "message": "Resource not found" });
    for can in [Can::Resume, Can::Load, Can::V2, Can::No] {
        let checkout = held_once(can);
        let to = checkout.0.join("again");
        let mut parts = vec![can.starts("Fake").into()];
        let mut request = 2;
        if can != Can::No {
            parts.push(can.asked_again(gone.clone()));
            request += 1;
        }
        parts.push(opens(request).into());
        parts.push(can.turn(request + 1, vec![says_so(can, "SECOND ANSWER")]));
        let steps = all(to.clone(), parts);
        let lines = in_turn(&["the second question", "yes"]);
        let (held, drawn, hints, _) = chat_in(&checkout, steps, lines);
        held.unwrap();
        let prompts = support::prompts(&to);
        let [told, message] = prompts[0].as_slice() else {
            panic!("{prompts:?}");
        };
        assert_eq!(message, "the second question");
        for past in ["the first question", "> FIRST ANSWER"] {
            assert!(told.contains(past), "{can:?}: {told}");
            assert!(hints.contains(past), "{can:?}: {hints}");
        }
        assert!(!drawn.contains("OLD WORDS"), "{drawn}");
        let why = drawn.contains("(Fake could not open the session it had here: the agent refused");
        assert_eq!(why, can != Can::No, "{can:?}: {drawn}");
        assert!(
            drawn.contains(
                "(the agent has not seen these: they go with your next message, shown first)\n"
            ),
            "{drawn}"
        );
    }
}

// ⚠ One that could not be opened is not asked for again, also where the new one
// has its id and the chat ended before anything was sent there: its agent would be
// taken to know what it was never told.
#[test]
fn a_session_that_could_not_be_opened_is_not_asked_for_again() {
    let can = Can::Resume;
    let checkout = held_once(can);
    let gone = json!({ "code": -32002, "message": "Resource not found" });
    let refuses = vec![
        can.starts("Fake").into(),
        can.asked_again(gone),
        opens(3).into(),
    ];
    let refuses = all(checkout.0.join("refuses"), refuses);
    let (held, ..) = chat_in(&checkout, refuses, vec![ends()]);
    held.unwrap();
    let to = checkout.0.join("again");
    let answers = vec![
        can.starts("Fake").into(),
        opens(2).into(),
        can.turn(3, vec![chunk("SECOND ANSWER")]),
    ];
    let lines = in_turn(&["the second question", "yes"]);
    let (held, ..) = chat_in(&checkout, all(to.clone(), answers), lines);
    held.unwrap();
    let sent = support::prompts(&to);
    assert!(sent[0][0].contains("> FIRST ANSWER\n"), "{sent:?}");
}

// ⚠ An agent that stops as it opens its old session would do so each time: it
// is started once more, for a new one, and that is the one opened from then on.
#[test]
fn an_agent_that_stops_over_its_old_session_is_started_again_for_a_new_one() {
    let can = Can::Resume;
    let checkout = held_once(can);
    let to = checkout.0.join("again");
    let mut stops: Vec<Step> = can.starts("Fake").into();
    stops.extend([expect(r#""method":"session/resume""#), Step::Exit(1)]);
    let starts = all(
        to.clone(),
        vec![
            can.starts("Fake").into(),
            opens(2).into(),
            can.turn(3, vec![chunk("SECOND ANSWER")]),
        ],
    );
    let (held, drawn, _, record) = chat_in_among(
        &checkout,
        stops,
        vec![("fake", "Fake", starts)],
        in_turn(&["the second question", "yes", "more"])
            .into_iter()
            .take(2)
            .chain([ends()])
            .collect(),
    );
    held.unwrap();
    assert!(
        drawn.contains(
            "(Fake could not open the session it had here: the agent stopped. It has a new one)\n"
        ),
        "{drawn}"
    );
    assert!(drawn.ends_with("SECOND ANSWER\n"), "{drawn}");
    let prompts = support::prompts(&to);
    assert!(prompts[0][0].contains("> FIRST ANSWER"), "{prompts:?}");
    let rows = lines_of_record(&record);
    let knows: Vec<_> = rows
        .iter()
        .filter(|row| row.get("knows").is_some())
        .collect();
    // Before each turn what it may have by its end, and after it what it has.
    let may = |through: usize| json!({ "through": through });
    assert_eq!(
        knows,
        [
            &json!({ "knows": "fake", "session": "s1", "through": 0, "may": may(1),
                     "passed": true }),
            &json!({ "knows": "fake", "session": "s1", "through": 2, "passed": true }),
            &json!({ "knows": "fake" }),
            &json!({ "knows": "fake", "session": "s1", "through": 0, "may": may(3),
                     "passed": false }),
            &json!({ "knows": "fake", "session": "s1", "through": 4, "passed": true }),
        ]
    );
}

// Each agent of the chat comes back in its own session as it is named, and is
// sent what others said and did since it last spoke.
#[test]
fn each_agent_comes_back_in_its_own_session() {
    let can = Can::Resume;
    let checkout = Checkout::new();
    let once = |name: &str, title: &str, answers: &[&str]| {
        let mut parts: Vec<Vec<Step>> = vec![can.starts(title).into(), opens(2).into()];
        for (id, answer) in (3..).zip(answers) {
            parts.push(can.turn(id, vec![chunk(answer)]));
        }
        all(checkout.0.join(name), parts)
    };
    let (held, _, _, _) = chat_in_among(
        &checkout,
        once("fake-1", "Fake", &["FAKE ONE", "FAKE TWO"]),
        vec![(
            "other-acp",
            "Other",
            once("other-1", "Other", &["OTHER ONE"]),
        )],
        in_turn(&["first", "/other second", "yes", "/fake third", "yes"]),
    );
    held.unwrap();

    let again = |name: &str, title: &str, answer: &str| {
        let parts = vec![
            can.starts(title).into(),
            can.asked_again(json!({})),
            can.turn(3, vec![chunk(answer)]),
        ];
        all(checkout.0.join(name), parts)
    };
    let (held, _, hints, _) = chat_in_among(
        &checkout,
        again("fake-2", "Fake", "FAKE THREE"),
        vec![("other-acp", "Other", again("other-2", "Other", "OTHER TWO"))],
        in_turn(&["/brief other", "/other fourth", "yes", "/fake fifth", "yes"]),
    );
    held.unwrap();
    assert!(
        hints.contains("(starting Other)\n(Other goes on in the session it had here)\n"),
        "{hints}"
    );
    let told = |name: &str| support::prompts(&checkout.0.join(name)).concat();
    let other = told("other-2");
    let [missed, message] = other.as_slice() else {
        panic!("{other:?}");
    };
    assert_eq!(message, "fourth");
    assert!(
        missed.contains(
            "- #5 The developer, to Fake: third\n- #6 Fake answered, in full:\n> FAKE TWO\n"
        ),
        "{missed}"
    );
    for known in ["- #1 ", "- #2 ", "- #3 ", "- #4 ", "FAKE ONE", "OTHER ONE"] {
        assert!(!missed.contains(known), "{known} in {missed}");
    }
    // As the preview told before it was started.
    let shown = hints.split_once("Other would be sent:\n").unwrap().1;
    let shown = shown.split_once("\n> ").unwrap().0;
    assert!(
        shown.contains("- #5 ") && !shown.contains("- #4 "),
        "{shown}"
    );
    let fake = told("fake-2");
    assert!(
        fake[0].contains("- #7 The developer, to Other: fourth\n"),
        "{fake:?}"
    );
    assert!(!fake[0].contains("- #6 "), "{fake:?}");
}

// ⚠ A chat can be opened again with another agent than the one that had the
// last turn there. What others were asked and said since is shown before that
// one is told it, though it goes on in its session and passed such a yes before.
#[test]
fn who_comes_back_to_a_chat_opened_again_is_not_told_of_others_unseen() {
    let can = Can::Resume;
    let checkout = Checkout::new();
    let plays = |name: &str, title: &str, opened: Vec<Step>, says: &str| {
        let parts = vec![
            can.starts(title).into(),
            opened,
            can.turn(3, vec![chunk(says)]),
        ];
        all(checkout.0.join(name), parts)
    };
    let other = plays("other-1", "Other", opens(2).into(), "OTHER ONE");
    let (held, _, _, _) = chat_in_among(
        &checkout,
        plays("fake-1", "Fake", opens(2).into(), "FAKE ONE"),
        vec![("other-acp", "Other", other)],
        in_turn(&["first", "/other second", "yes"]),
    );
    held.unwrap();

    let (held, drawn, hints, _) = chat_in(
        &checkout,
        plays("fake-2", "Fake", can.asked_again(json!({})), "FAKE TWO"),
        in_turn(&["never", "no", "third", "yes"]),
    );
    held.unwrap();
    let shown = "Before your message, Fake would be sent this to catch it up:\n";
    assert_eq!(hints.matches(shown).count(), 2, "{hints}");
    assert!(hints.contains("\n  | > OTHER ONE\n"), "{hints}");
    let asks = "\n? Send it to Fake? yes sends it with your message; edit lets you change it \
                first; no sends nothing\n";
    assert_eq!(hints.matches(asks).count(), 2, "{hints}");
    assert!(drawn.ends_with("FAKE TWO\n"), "{drawn}");
    let sent = support::prompts(&checkout.0.join("fake-2"));
    let [told] = sent.as_slice() else {
        panic!("{sent:?}");
    };
    assert_eq!(told[1], "third");
    assert!(told[0].contains("\n> OTHER ONE\n"), "{told:?}");
}

// ⚠ A turn that nothing says the end of, its agent or the chat having ended in
// it, is told of again in the session opened again: that may not have it.
#[test]
fn a_message_cut_short_is_told_again_in_the_session_opened_again() {
    let can = Can::Resume;
    let checkout = Checkout::new();
    let steps = all(
        checkout.0.join("first"),
        vec![
            can.starts("Fake").into(),
            opens(2).into(),
            can.turn(3, vec![chunk("ONE")]),
            vec![
                expect(r#""method":"session/prompt""#),
                chunk("HALF"),
                Step::Exit(1),
            ],
        ],
    );
    let lines = vec![typing("> ", "first"), typing("> ", "second")];
    let (held, _, _, _) = chat_in(&checkout, steps, lines);
    assert!(held.unwrap_err().is::<telmoni::chat::Stopped>());

    let to = checkout.0.join("again");
    let steps = all(
        to.clone(),
        vec![
            can.starts("Fake").into(),
            can.asked_again(json!({})),
            can.turn(3, vec![chunk("ok")]),
        ],
    );
    let (held, drawn, _, _) = chat_in(&checkout, steps, in_turn(&["go on"]));
    held.unwrap();
    assert!(
        drawn.contains(
            "(Fake goes on in the session it had here: what it missed goes with your next \
             message)\n"
        ),
        "{drawn}"
    );
    let told = &support::prompts(&to)[0][0];
    assert!(
        told.contains(
            "- #3 The developer, to Fake: second\n- #4 Fake answered, in full:\n> HALF\n\
             > (its turn ended: error: the agent stopped)\n"
        ),
        "{told}"
    );
    assert!(!told.contains("- #2 "), "{told}");
}

/// What a stand-in does in a turn for the chat of `checkout` to be as if killed
/// there, and what makes it so once that is over: only what its record held by
/// then is left.
fn as_if_killed(checkout: &Checkout) -> (Step, impl FnOnce()) {
    let [record, left] = ["chats/one.jsonl", "killed"].map(|name| checkout.0.join(name));
    let copies = shell(&format!("cp '{}' '{}'", record.display(), left.display()));
    (copies, move || std::fs::rename(left, record).unwrap())
}

/// A chat that was killed as Other had begun on its message `at`, one, two or
/// three: Other was asked "second" and "fourth", with what Fake had said before
/// each, and "fifth".
fn killed_in(at: usize) -> Checkout {
    let can = Can::Resume;
    let checkout = Checkout::new();
    let fake = vec![
        can.starts("Fake").into(),
        opens(2).into(),
        can.turn(3, vec![chunk("ONE")]),
        can.turn(4, vec![chunk("THREE")]),
    ];
    let (copies, back) = as_if_killed(&checkout);
    let mut turns = [(); 3].map(|()| vec![chunk("done")]);
    turns[at - 1].insert(0, copies);
    let mut other = vec![can.starts("Other").into(), opens(2).into()];
    other.extend((3..).zip(turns).map(|(id, did)| can.turn(id, did)));
    let lines = ["first", "/other second", "yes", "/fake third", "yes"];
    let more = ["/other fourth", "yes", "fifth"];
    let (held, ..) = chat_in_among(
        &checkout,
        all(checkout.0.join("fake"), fake),
        vec![("other-acp", "Other", all(checkout.0.join("other"), other))],
        in_turn(&[&lines[..], &more[..]].concat()),
    );
    held.unwrap();
    back();
    checkout
}

/// The chat of `killed_in` for `at`, opened again and gone on with in Other,
/// which had been sent `text` last: that is then kept from it by `exclude`,
/// where there is one.
fn goes_on_after_a_kill(at: usize, text: &str, exclude: Option<&'static str>) {
    let (can, checkout) = (Can::Resume, killed_in(at));
    let to = checkout.0.join("again");
    let opened = match exclude {
        Some(_) => opens(2).into(),
        None => can.asked_again(json!({})),
    };
    let turn = can.turn(3, vec![chunk("ok")]);
    let other = vec![can.starts("Other").into(), opened, turn];
    let fake = vec![can.starts("Fake").into(), can.asked_again(json!({}))];
    let lines: Vec<_> = exclude.into_iter().chain(["/other go on", "yes"]).collect();
    let (held, _, hints, _) = chat_in_among(
        &checkout,
        all(checkout.0.join("fake-again"), fake),
        vec![("other-acp", "Other", all(to.clone(), other))],
        in_turn(&lines),
    );
    held.unwrap_or_else(|why| panic!("{at}: {why:#}\n{hints}"));
    let told = &support::prompts(&to)[0][0];
    assert_eq!(told.contains(text), exclude.is_none(), "{at}: {told}");
    let said = "(Other had some of that in the session it had here: it gets a new one, without \
                it)\n";
    assert_eq!(hints.contains(said), exclude.is_some(), "{at}: {hints}");
}

// ⚠ A chat that is killed in a turn says no more of it, and the session has what
// went with the message all the same. Its agent goes on in that, told once more
// of what it may not have; and in a new one where some of it is excluded since.
#[test]
fn what_was_sent_as_a_chat_was_killed_is_known_to_be_in_the_session() {
    std::thread::scope(|cases| {
        for (at, text, exclude) in [
            (1, "ONE", "/exclude 2 @other"),
            (2, "THREE", "/exclude 6 @other"),
            (3, "fifth", "/exclude 9 @other"),
        ] {
            for exclude in [None, Some(exclude)] {
                cases.spawn(move || goes_on_after_a_kill(at, text, exclude));
            }
        }
    });
}

// ⚠ All that went with it is told again too, and as it is written, not as the
// person had changed it: what they took out is shown before it goes. The same
// where the chat itself was killed.
#[test]
fn what_was_taken_out_of_a_message_cut_short_is_shown_before_it_is_told_again() {
    for killed in [false, true] {
        let can = Can::Resume;
        let checkout = Checkout::new();
        let file = checkout.0.join("chats/one.handover.md");
        let (copies, back) = as_if_killed(&checkout);
        let fake = vec![
            can.starts("Fake").into(),
            opens(2).into(),
            can.turn(3, vec![chunk("ONE")]),
            vec![
                expect(r#""method":"session/prompt""#),
                copies,
                Step::Exit(1),
            ],
        ];
        let other = vec![
            can.starts("Other").into(),
            opens(2).into(),
            can.turn(3, vec![chunk("SECRET")]),
        ];
        let mut thens = in_turn(&["first", "/other second", "yes", "/fake third", "edit"]);
        thens.pop();
        thens.push(then("yes or no? ", || {
            std::fs::write(&file, "only this\n").unwrap();
            vec![line("yes")]
        }));
        thens.extend([typing("yes or no? ", "yes"), ends()]);
        let before = checkout.0.join("before");
        let (held, ..) = chat_in_among(
            &checkout,
            all(before.clone(), fake),
            vec![("other-acp", "Other", all(checkout.0.join("other"), other))],
            thens,
        );
        held.unwrap();
        assert_eq!(support::prompts(&before)[1], ["only this\n", "third"]);
        if killed {
            back();
        }

        let to = checkout.0.join("again");
        let steps = all(
            to.clone(),
            vec![
                can.starts("Fake").into(),
                can.asked_again(json!({})),
                can.turn(3, vec![chunk("ok")]),
            ],
        );
        let (held, _, hints, _) = chat_in(&checkout, steps, in_turn(&["go on", "yes"]));
        held.unwrap_or_else(|why| panic!("{killed}: {why:#}\n{hints}"));
        let told = &support::prompts(&to)[0][0];
        assert!(told.contains("> SECRET\n"), "{told}");
        for said in [
            "(this is written anew, without what you changed in it before)\n",
            "\n  | > SECRET\n",
        ] {
            assert_eq!(hints.matches(said).count(), 1, "{killed} {said}\n{hints}");
        }
    }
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

// ⚠ What is excluded for an agent that is not here now would come back with the
// session it had: it gets a new one, without that. Where it may have it again by
// then it goes on in the old one.
#[test]
fn an_agent_away_gets_a_new_session_where_its_old_one_has_what_is_excluded() {
    let can = Can::Resume;
    let checkout = Checkout::new();
    let once = |name: &str, title: &str| {
        let parts = vec![
            can.starts(title).into(),
            opens(2).into(),
            can.turn(3, vec![chunk("so")]),
        ];
        all(checkout.0.join(name), parts)
    };
    let (held, _, _, _) = chat_in_among(
        &checkout,
        once("fake-1", "Fake"),
        vec![("other-acp", "Other", once("other-1", "Other"))],
        in_turn(&["the SECRET", "/other second", "yes"]),
    );
    held.unwrap();
    let had = "(Other had some of that in the session it had here: it gets a new one, without \
               it)\n";
    let again = |to: &str, other: Vec<Step>, lines: &[&'static str]| {
        let parts = vec![can.starts("Fake").into(), can.asked_again(json!({}))];
        let fake = all(checkout.0.join(format!("fake-{to}")), parts);
        let seconds = vec![("other-acp", "Other", other)];
        let (held, drawn, hints, _) = chat_in_among(&checkout, fake, seconds, in_turn(lines));
        held.unwrap();
        assert!(hints.contains(had), "{hints}");
        let to = checkout.0.join(to);
        let told = support::prompts(&to).concat().concat();
        (methods(&to), told, drawn + &hints)
    };
    let parts = vec![
        can.starts("Other").into(),
        can.asked_again(json!({})),
        can.turn(3, vec![chunk("so")]),
    ];
    let lines = ["/exclude 1 @other", "/include 1 @other", "/other go on"];
    let (asked, told, _) = again("other-2", all(checkout.0.join("other-2"), parts), &lines);
    assert_eq!(asked, ["session/resume", "session/prompt"], "{told}");
    let lines = ["/exclude 1 @other", "/brief other", "/other go on", "yes"];
    let (asked, told, shown) = again("other-3", once("other-3", "Other"), &lines);
    // What it would be told by then is what the new one lacks, not the old.
    let brief = part(&shown, "Other would be sent:\n", "Before your message");
    assert!(brief.contains("- #2 Fake answered, in full:"), "{brief}");
    assert!(!brief.contains("SECRET"), "{brief}");
    assert_eq!(asked, ["session/new", "session/prompt"]);
    assert!(!told.contains("SECRET"), "{told}");
    assert!(
        told.contains("- #2 Fake answered, in full:\n> so\n"),
        "{told}"
    );
    let why = "(Other has a new session: what is kept from it is in the one it had here)\n";
    assert!(shown.contains(why), "{shown}");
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

// ⚠ A message whose line is lost leaves its number to the one behind it, and how
// much a session knows is counted by those. So none is opened again, also where
// the person lets all be told before its agent is back: a new one is told that.
#[test]
fn a_damaged_record_has_no_session_opened_again() {
    let can = Can::Resume;
    let checkout = Checkout::new();
    let kept = |name: &str| checkout.0.join(name);
    let plays = |name: &str, title: &str, says: &[&str]| {
        let mut parts = vec![can.starts(title).into(), opens(2).into()];
        parts.extend(
            (3..)
                .zip(says)
                .map(|(id, says)| can.turn(id, vec![chunk(says)])),
        );
        all(kept(name), parts)
    };
    let holds = |fake, other, lines: &[&'static str]| {
        let others = vec![("other-acp", "Other", other)];
        let (held, _, hints, _) = chat_in_among(&checkout, fake, others, in_turn(lines));
        held.unwrap();
        hints
    };
    holds(
        plays("fake-1", "Fake", &["ONE", "THREE"]),
        plays("other-1", "Other", &["TWO"]),
        &["first", "/other second", "yes", "/fake third", "yes"],
    );
    damages(&checkout, r#""text":"first""#);
    let hints = holds(
        plays("fake-2", "Fake", &[]),
        plays("other-2", "Other", &["FOUR"]),
        &["/include 1-5", "/other go on", "yes"],
    );
    // An agent that is asked for one all the same, and stops, gets a new one
    // too: that is said.
    assert!(hints.contains("(starting Other)"), "{hints}");
    assert!(!hints.contains("the session it had here"), "{hints}");
    let sent = support::prompts(&kept("other-2"));
    for said in ["> ONE\n", "> TWO\n", "> THREE\n"] {
        assert!(sent[0][0].contains(said), "{said}\n{sent:?}");
    }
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

/// ⚠ What an agent was sent in a turn that failed, or that it refused, may be
/// in its session for good, whatever goes well there later: it is said as that
/// is excluded, and the session is not opened again.
#[test]
fn what_was_sent_in_a_turn_that_came_to_nothing_may_stay_in_its_session() {
    let can = Can::Resume;
    let failed = json!({ "error": { "code": -32603, "message": "Internal error" } });
    let refused = json!({ "result": { "stopReason": "refusal" } });
    // After one that failed the chat is back with Fake, and asks again.
    for (ends, asks_again) in [(failed, true), (refused, false)] {
        let mut answer = json!({ "jsonrpc": "2.0", "id": 3 });
        let fields = ends.as_object().unwrap().clone();
        answer.as_object_mut().unwrap().extend(fields);
        let checkout = Checkout::new();
        let once = |name: &str, title: &str| {
            let parts = vec![
                can.starts(title).into(),
                opens(2).into(),
                can.turn(3, vec![chunk("so")]),
            ];
            all(checkout.0.join(name), parts)
        };
        let other = vec![
            can.starts("Other").into(),
            opens(2).into(),
            vec![
                expect(r#""method":"session/prompt""#),
                Step::Send(answer.clone()),
            ],
            can.turn(4, vec![chunk("ok")]),
        ];
        let to = checkout.0.join("other-1");
        let mut lines = vec![
            "the SECRET",
            "/other second",
            "yes",
            "/exclude 1 @other",
            "/other third",
        ];
        lines.extend(asks_again.then_some("yes"));
        let (held, _, hints, _) = chat_in_among(
            &checkout,
            once("fake-1", "Fake"),
            vec![("other-acp", "Other", all(to.clone(), other))],
            in_turn(&lines),
        );
        held.unwrap();
        let says = "(⚠ Other may have some of that in its session here, which cannot be taken \
                    back: it gets a new one once it is started again)\n";
        assert!(hints.contains(says), "{answer}\n{hints}");
        let sent = support::prompts(&to);
        assert!(sent[0].concat().contains("SECRET"), "{sent:?}");
        assert!(!sent[1].concat().contains("SECRET"), "{sent:?}");

        let to = checkout.0.join("other-2");
        let fake = all(
            checkout.0.join("fake-2"),
            vec![can.starts("Fake").into(), can.asked_again(json!({}))],
        );
        let (held, _, _, _) = chat_in_among(
            &checkout,
            fake,
            vec![("other-acp", "Other", once("other-2", "Other"))],
            in_turn(&["/other go on", "yes"]),
        );
        held.unwrap();
        assert_eq!(methods(&to), ["session/new", "session/prompt"], "{answer}");
        let told = support::prompts(&to).concat().concat();
        assert!(!told.contains("SECRET"), "{told}");
    }
}

// ⚠ What a line said that can no longer be read may have been that a message is
// excluded, or that a decision no longer stands: that is said, and nothing from
// before it goes to anybody until the person lets it. That then holds.
#[test]
fn a_line_that_cannot_be_read_may_have_been_what_was_excluded() {
    let can = Can::No;
    let checkout = Checkout::new();
    let plays = |name: &str, title: &str, turns: u64| {
        let mut parts = vec![can.starts(title).into(), opens(2).into()];
        parts.extend((3..3 + turns).map(|id| can.turn(id, vec![chunk("so")])));
        all(checkout.0.join(name), parts)
    };
    let holds = |name: &str, lines: &[&'static str], turns: (u64, u64)| {
        let fake = plays(&format!("fake-{name}"), "Fake", turns.0);
        let other = plays(&format!("other-{name}"), "Other", turns.1);
        let others = vec![("other-acp", "Other", other)];
        let (held, drawn, hints, _) = chat_in_among(&checkout, fake, others, in_turn(lines));
        held.unwrap();
        let to = support::prompts(&checkout.0.join(format!("other-{name}")));
        (drawn, hints, to.concat().concat())
    };
    holds("1", &["the SECRET", "/exclude 1 @other"], (1, 0));
    damages(&checkout, r#""hide""#);

    let warns = "(⚠ line 5 of this chat's record is damaged";
    let (drawn, _, told) = holds("2", &["/other go on"], (0, 1));
    assert!(drawn.contains(warns), "{drawn}");
    assert!(!told.contains("SECRET"), "{told}");
    // It is said once, and what they let through stays so.
    let (drawn, _, told) = holds("3", &["/include 1-2", "/other and now", "yes"], (0, 1));
    assert!(!drawn.contains(warns), "{drawn}");
    assert!(told.contains("SECRET"), "{told}");
    let (drawn, hints, _) = holds("4", &["/brief other", "/thread"], (0, 0));
    assert!(!drawn.contains(warns), "{drawn}");
    assert!(!hints.contains("kept from"), "{hints}");
}

// A last line that lacks its end was being written as the chat ended: what it
// was to keep may be lost, which is said once.
#[test]
fn a_last_line_that_was_cut_short_is_said_to_be_lost() {
    let checkout = held_once(Can::No);
    let record = checkout.0.join("chats/one.jsonl");
    let rows = std::fs::read_to_string(&record).unwrap();
    std::fs::write(&record, rows + "{\"at\":17,\"for\":[\"ot").unwrap();
    for (name, said) in [("2", true), ("3", false)] {
        let steps = all(
            checkout.0.join(name),
            vec![Can::No.starts("Fake").into(), opens(2).into()],
        );
        let (held, drawn, _, _) = chat_in(&checkout, steps, vec![ends()]);
        held.unwrap();
        let warns = "(⚠ the last line of this chat's record was cut short as the chat ended: what \
                     it was to keep is lost)\n";
        assert_eq!(drawn.contains(warns), said, "{drawn}");
    }
}
