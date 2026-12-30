//! What an agent says in a way this chat does not know changes nothing that
//! the chat rests on: it begins no turn, ends none, and is no word that the
//! agent has its session.

use super::*;

/// Updates of kinds that this chat does not read, or that the protocol does
/// not have, whatever they hold by the names it knows.
fn unknown() -> Vec<Step> {
    let text = json!({ "type": "text", "text": "not for the chat" });
    vec![
        update(
            "_progress",
            json!({ "state": "running", "messageId": "m", "content": text }),
        ),
        update(
            "_future",
            json!({ "state": "idle", "stopReason": "end_turn" }),
        ),
        update("session_info_update", json!({ "title": "A title" })),
        update("notice", json!({ "content": text })),
        update("compaction_update", json!({ "status": "running" })),
        update("replay_complete", json!({})),
        update("agent_reply", json!({ "content": text })),
        Step::Send(json!({ "jsonrpc": "2.0", "method": "session/update",
            "params": { "sessionId": "s1", "update": { "sessionUpdate": 5 } } })),
        Step::Send(json!({ "jsonrpc": "2.0", "method": "session/update",
            "params": { "sessionId": "s1", "update": { "content": text } } })),
    ]
}

// ⚠ An update of a kind this chat does not know is no word that its agent has
// begun on the message. Where the agent then answers that the session is not
// there, it is given another, and the next message goes to that one.
#[test]
fn what_is_not_known_hides_no_lost_session() {
    for v2 in [false, true] {
        let mut steps = if v2 { opening_v2("Fake") } else { opening() };
        steps.push(prompt("go"));
        steps.extend(unknown());
        steps.push(no_session(3, "s1"));
        steps.extend(another(4, "s2", json!([])));
        steps.push(expect_all(&[
            r#""method":"session/prompt""#,
            r#""sessionId":"s2""#,
            r#""text":"next""#,
        ]));
        if v2 {
            steps.extend([
                taken(5, "u5"),
                within("s2", state("running", None)),
                within("s2", says("a5", "there")),
                within("s2", state("idle", Some("end_turn"))),
            ]);
        } else {
            steps.extend([chunk_in("s2", "there"), done(5, "end_turn")]);
        }
        steps.push(Step::UntilInputCloses);
        let typed = vec![line("go"), line("next"), line("yes"), Event::InputClosed];
        let told = telling(steps, typed, vec![]);
        told.held.as_ref().unwrap();
        let said = |line: &String| line.split_once(": ").unwrap().1.to_owned();
        let said: Vec<String> = told.events.iter().map(said).collect();
        let there = if v2 {
            r#"text a5 + ["there"]"#
        } else {
            r#"text - + ["there"]"#
        };
        assert_eq!(
            said,
            [
                r#"failed -32002 "Resource not found""#,
                there,
                "end end_turn"
            ],
            "{}",
            told.drawn
        );
        assert_eq!(
            told.drawn
                .matches("lost its session: opening another")
                .count(),
            1,
            "{}",
            told.drawn
        );
        assert!(told.drawn.ends_with("there\n"), "{}", told.drawn);
    }
}

// Such an update neither ends a turn nor keeps one open, nor is it part of
// what the agent answered: the turn ends as its agent says, with what that
// said.
#[test]
fn what_is_not_known_is_no_part_of_a_turn() {
    for v2 in [false, true] {
        let mut steps = begun(v2);
        steps.extend(unknown());
        steps.push(says("a1", "mine"));
        steps.extend(unknown());
        steps.extend([over(v2, 3, "end_turn"), prompt("two")]);
        if v2 {
            steps.extend([taken(4, "u2"), state("running", None)]);
        }
        steps.extend(unknown());
        steps.extend([
            says("a2", "next"),
            over(v2, 4, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let typed = vec![line("go"), line("two"), Event::InputClosed];
        let told = telling(steps, typed, vec![]);
        told.held.as_ref().unwrap();
        assert_eq!(
            told.events,
            [
                r#"fake s1 1: text a1 + ["mine"]"#,
                "fake s1 1: end end_turn",
                r#"fake s1 2: text a2 + ["next"]"#,
                "fake s1 2: end end_turn",
            ],
            "{}",
            told.drawn
        );
        assert_eq!(
            answers_of(&told.record, "text"),
            [json!("mine"), json!("next")]
        );
    }
}

// ⚠ Once a v2 agent has answered that its session has the message, the session
// is there, whatever it says of the work on it: a failure that reads as
// something not found is that work's, and takes no session away. The next
// message goes to the same one.
#[test]
fn a_v2_agent_that_has_the_message_has_its_session() {
    for echoes in [false, true] {
        let mut steps = opening_v2("Fake");
        steps.extend([prompt("go"), taken(3, "u1")]);
        if echoes {
            steps.push(update(
                "user_message",
                json!({ "messageId": "u1", "content": { "type": "text", "text": "go" } }),
            ));
        }
        steps.extend([
            state("running", None),
            update(
                "state_update",
                json!({ "state": "idle", "stopReason": "error",
                    "error": { "code": -32002, "message": "Resource not found" } }),
            ),
            prompt("next"),
            taken(4, "u2"),
            state("running", None),
            says("a2", "there"),
            state("idle", Some("end_turn")),
            Step::UntilInputCloses,
        ]);
        let typed = vec![line("go"), line("next"), Event::InputClosed];
        let told = telling(steps, typed, vec![]);
        told.held.as_ref().unwrap();
        assert_eq!(
            told.events,
            [
                r#"fake s1 1: failed -32002 "Resource not found""#,
                r#"fake s1 2: text a2 + ["there"]"#,
                "fake s1 2: end end_turn",
            ],
            "{}",
            told.drawn
        );
        assert!(!told.drawn.contains("lost its session"), "{}", told.drawn);
    }
}
