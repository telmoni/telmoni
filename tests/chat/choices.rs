//! The answers to a question are one list: what one who follows a chat by its
//! events is told there is to pick from is what a person is shown, by the
//! same numbers, and an answer picks the same of both.

use super::*;

/// The call `id` that runs `command` in the folder `sub` of the chat's.
fn runs(id: &str, command: &str, sub: &str) -> serde_json::Value {
    json!({ "toolCallId": id, "title": "Terminal", "kind": "execute",
        "rawInput": { "command": command, "cwd": sub } })
}

// A screen can choose the second question first. Nothing else can take
// that answer, even with the same request id and revision.
#[test]
fn a_screen_answers_only_the_request_it_read() {
    for v2 in [false, true] {
        let mut steps = begun(v2);
        steps.extend([
            asks_in(v2, "first", runs("t1", "make", "one")),
            asks_in(v2, "second", runs("t2", "rm -rf out", "two")),
            answered("second", "selected", Some("once")),
            answered("first", "selected", Some("no")),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let mut first = None;
        let mut ends = Vec::new();
        let (held, drawn, _, _) = chat_reporting(
            steps,
            Among {
                seconds: vec![],
                others: &Vec::new,
                recorded: false,
            },
            vec![line("go")],
            vec![],
            None,
            None,
            &mut |source, event, send| match event {
                AgentEvent::PermissionRequest(p) if p.id == "first" => first = Some(p.clone()),
                AgentEvent::PermissionRequest(p) => {
                    for field in 0..4 {
                        let mut other = source.clone();
                        match field {
                            0 => other.agent = "another".into(),
                            1 => other.thread = "another".into(),
                            2 => other.session = "another".into(),
                            _ => other.turn = None,
                        }
                        send.send(p.reply(&other, "no".into())).unwrap();
                    }
                    for text in ["1", "y", "yes", "no"] {
                        send.send(p.reply(source, text.into())).unwrap();
                    }
                    send.send(first.as_ref().unwrap().reply(source, "no".into()))
                        .unwrap();
                    send.send(Event::InputClosed).unwrap();
                }
                AgentEvent::PermissionEnded(p) => ends.push(p.id.clone()),
                _ => {}
            },
        );
        held.unwrap();
        assert_eq!(ends, [json!("second"), json!("first")], "{drawn}");
        assert_eq!(drawn.matches("answer ignored").count(), 5, "{drawn}");
        assert_eq!(drawn.matches("no refuses it").count(), 2, "{drawn}");
    }
}

#[test]
fn an_ambiguous_request_id_is_refused_and_a_later_reuse_needs_a_new_answer() {
    for v2 in [false, true] {
        let mut steps = begun(v2);
        steps.extend([
            asks_in(v2, "p", runs("a", "make", "one")),
            asks_in(v2, "p", runs("b", "make clean", "two")),
            answered("p", "cancelled", None),
            answered("p", "cancelled", None),
            asks_in(v2, "p", runs("c", "make check", "three")),
            answered("p", "selected", Some("no")),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let mut old = None;
        let mut ended = Vec::new();
        let (held, drawn, _, _) = chat_reporting(
            steps,
            Among {
                seconds: vec![],
                others: &Vec::new,
                recorded: false,
            },
            vec![line("go")],
            vec![],
            None,
            None,
            &mut |source, event, send| match event {
                AgentEvent::PermissionRequest(p) => {
                    if let Some(old) = old.take() {
                        send.send(old).unwrap();
                        send.send(p.reply(source, "no".into())).unwrap();
                        send.send(Event::InputClosed).unwrap();
                    } else {
                        old = Some(p.reply(source, "yes".into()));
                    }
                }
                AgentEvent::PermissionEnded(p) => ended.push(p.how.clone()),
                _ => {}
            },
        );
        held.unwrap();
        assert!(
            matches!(&ended[..], [Ending::Cancelled, Ending::Answered(o)] if o.id == "no"),
            "{drawn}"
        );
        assert!(drawn.contains("answer ignored"), "{drawn}");
    }
}
