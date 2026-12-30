//! What an agent sends that is not as the protocol has it costs itself and
//! nothing else: not what was said before it, nor what is done about a session
//! that is gone.

use super::*;

/// What stands for a message's content that nobody can read: one block, a
/// list, a field left out, a field of another type than the protocol's, and
/// null where that takes nothing back.
fn unread() -> Vec<serde_json::Value> {
    vec![
        json!({ "type": "text", "text": 5 }),
        json!({ "type": "text", "text": null }),
        json!({ "type": "text" }),
        json!({ "text": ["one"] }),
        json!({}),
        json!([{ "type": "text", "text": 5 }]),
        json!([{ "type": "text" }, {}]),
        json!([5]),
        json!([null]),
        json!("one"),
        json!(5),
        json!(true),
    ]
}

// ⚠ A message told whole in a way nobody can read takes back nothing of what
// it said: only null, or a list with nothing in it, does that, as the protocol
// has it. So it is with a thought, and in either version.
#[test]
fn a_message_nobody_can_read_takes_nothing_back() {
    let text = |text: &str| json!({ "type": "text", "text": text });
    for v2 in [false, true] {
        let mut steps = begun(v2);
        steps.extend([
            says("m", "kept"),
            update(
                "agent_thought_chunk",
                json!({ "messageId": "m", "content": text("why") }),
            ),
        ]);
        for content in unread() {
            for kind in ["agent_message", "agent_thought"] {
                let said = json!({ "messageId": "m", "content": content });
                steps.push(update(kind, said.clone()));
                steps.push(update(&format!("{kind}_chunk"), said));
            }
        }
        // Null is no piece of a message either, and what is left out says
        // nothing.
        steps.extend([
            update(
                "agent_message_chunk",
                json!({ "messageId": "m", "content": null }),
            ),
            update("agent_message", json!({ "messageId": "m" })),
            // Taken back as the protocol has it.
            says("n", "gone"),
            update(
                "agent_message",
                json!({ "messageId": "n", "content": null }),
            ),
            says("o", "gone too"),
            update("agent_message", json!({ "messageId": "o", "content": [] })),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let told = telling(steps, vec![line("go"), Event::InputClosed], vec![]);
        told.held.as_ref().unwrap();
        assert_eq!(
            told.events,
            [
                r#"text m + ["kept"]"#,
                r#"thought m + ["why"]"#,
                r#"text n + ["gone"]"#,
                "text n = []",
                r#"text o + ["gone too"]"#,
                "text o = []",
                "end end_turn",
            ]
            .map(|said| format!("fake s1 1: {said}")),
            "{}",
            told.drawn
        );
        assert_eq!(answers_of(&told.record, "text"), [json!("kept")]);
        assert!(told.drawn.starts_with("Fake 1"), "{}", told.drawn);
        assert!(told.drawn.contains("\nkept\n"), "{}", told.drawn);
    }
}

// What is told of a call or a plan in a way nobody can read leaves both as
// they were: what the call shows, where it is, how far it has come, and each
// step of the plan.
#[test]
fn a_call_and_a_plan_keep_what_nobody_can_read_would_take() {
    for v2 in [false, true] {
        let plan = |entries: serde_json::Value| {
            update(
                "plan_update",
                json!({ "plan": { "type": "items", "planId": "p", "entries": entries } }),
            )
        };
        let shown = json!([adds(v2, "/work/a"),
            { "type": "content", "content": { "type": "text", "text": "noted" } }]);
        let mut steps = begun(v2);
        steps.extend([
            tells_call(
                v2,
                true,
                "t1",
                json!({ "title": "Write", "kind": "edit", "status": "in_progress",
                    "content": shown, "locations": [{ "path": "/work/a", "line": 3 }] }),
            ),
            plan(json!([{ "content": "Go", "priority": "low", "status": "pending" }])),
        ]);
        let odd = [
            json!({ "title": 5 }),
            json!({ "title": ["Write"] }),
            json!({ "kind": 5 }),
            json!({ "status": 5 }),
            json!({ "status": ["completed"] }),
            json!({ "locations": 5 }),
            json!({ "locations": "/work/b" }),
            json!({ "locations": [5] }),
            json!({ "locations": [{ "line": 9 }] }),
            json!({ "locations": [{ "path": 5 }] }),
            json!({ "content": 5 }),
            json!({ "content": "x" }),
            json!({ "content": { "type": "diff", "path": "/work/b", "newText": "y" } }),
            json!({ "content": [5] }),
            json!({ "content": [null] }),
            json!({ "content": [{}] }),
            json!({ "content": [[]] }),
            json!({ "content": [{ "type": 5 }] }),
            json!({ "content": [{ "type": "content", "content": { "type": "text" } }] }),
            json!({ "content": [{ "type": "content",
                "content": { "type": "text", "text": 5 } }] }),
        ];
        steps.extend(odd.map(|said| tells_call(v2, false, "t1", said)));
        if !v2 {
            // In v1 what is null was not said.
            steps.push(tells_call(
                v2,
                false,
                "t1",
                json!({ "title": null, "kind": null, "status": null, "locations": null,
                    "content": null, "rawInput": null, "rawOutput": null }),
            ));
        } else {
            // A piece of what a call shows that names no kind is none.
            steps.extend(
                [json!(5), json!(null), json!({}), json!([]), json!("x")].map(|content| {
                    update(
                        "tool_call_content_chunk",
                        json!({ "toolCallId": "t1", "content": content }),
                    )
                }),
            );
        }
        steps.extend([
            plan(json!(5)),
            plan(json!(null)),
            plan(json!("Go")),
            plan(json!([5])),
            plan(json!([null])),
            plan(json!([{ "content": 5 }])),
            plan(json!([{ "priority": "low", "status": "pending" }])),
            update("plan_update", json!({ "plan": null })),
            update(
                "plan_update",
                json!({ "plan": { "type": "items", "planId": "p" } }),
            ),
            update(
                "plan_update",
                json!({ "plan": { "type": "items", "planId": 5, "entries": [] } }),
            ),
            update("plan_removed", json!({})),
            update("plan_removed", json!({ "planId": null })),
            update("plan_removed", json!({ "planId": ["p"] })),
            update("plan", json!({ "entries": null })),
            update("plan", json!({ "entries": [{ "content": null }] })),
            // Said again as it was, the plan is no news: it was kept.
            plan(json!([{ "content": "Go", "priority": "low", "status": "pending" }])),
            tells_call(v2, false, "t1", json!({ "status": "completed" })),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let told = telling(steps, vec![line("go"), Event::InputClosed], vec![]);
        told.held.as_ref().unwrap();
        let change = if v2 {
            "add /work/a"
        } else {
            r#"/work/a is "x\n""#
        };
        // Only a v2 call's first word can be of what it printed already.
        let printed = if v2 { " printed \"noted\"" } else { "" };
        let call = |begins: &str, status: &str| {
            let shown = format!("[{change}, \"noted\"]{printed}");
            format!("{begins} t1 {status} edit \"Write\" at /work/a:3 shows {shown}")
        };
        let expected = [
            call("call", "in_progress"),
            format!("changes t1 [{change}]"),
            r#"plan p ["Go" Low Pending]"#.to_owned(),
            call("call again", "completed"),
            "end end_turn".to_owned(),
        ];
        assert_eq!(
            told.events,
            expected.map(|said| format!("fake s1 1: {said}")),
            "{}",
            told.drawn
        );
        assert_eq!(answers_of(&told.record, "files"), [json!(["/work/a"])]);
    }
}

// Nothing that cannot be read is a word that an agent has begun on a message:
// where it then answers that its session is gone, it is given another.
#[test]
fn what_nobody_can_read_hides_no_lost_session() {
    for v2 in [false, true] {
        let mut steps = if v2 { opening_v2("Fake") } else { opening() };
        steps.push(prompt("go"));
        for content in unread() {
            for kind in ["agent_message", "agent_thought"] {
                let said = json!({ "messageId": "m", "content": content });
                steps.push(update(kind, said.clone()));
                steps.push(update(&format!("{kind}_chunk"), said));
            }
        }
        steps.extend([
            update("plan", json!({ "entries": 5 })),
            update("plan_update", json!({ "plan": 5 })),
            update("plan_removed", json!({ "planId": 5 })),
            update("user_message", json!({ "content": 5 })),
            update("user_message_chunk", json!({ "messageId": 5 })),
            update("tool_call", json!({ "title": "Whose?" })),
            Step::Raw(r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1"}}"#),
            no_session(3, "s1"),
        ]);
        steps.extend(another(4, "s2", json!([])));
        steps.push(Step::UntilInputCloses);
        let mut errors = Vec::new();
        let (drawn, _) = chat_events(
            steps,
            vec![line("go"), line("/usage"), Event::InputClosed],
            vec![],
            &mut |_, event| match event {
                AgentEvent::TurnEnded(Err(error)) => errors.push(error.code),
                other => panic!("unexpected event {other:?}"),
            },
        );
        assert_eq!(errors, [Some(-32002)]);
        assert!(drawn.contains("opening another"), "{drawn}");
    }
}

// ⚠ What would take the place of something, and can itself be read only in
// part, takes the place of nothing: a message told whole, what a call shows,
// where it is, and a plan each stand as they were, in what is told of the chat
// as in what is kept of it. So the file a call said it changed is still the
// turn's.
#[test]
fn what_is_only_partly_read_takes_no_place() {
    let text = |text: &str| json!({ "type": "text", "text": text });
    let step =
        |content: &str| json!({ "content": content, "priority": "low", "status": "pending" });
    for v2 in [false, true] {
        let plan = |entries: serde_json::Value| {
            update(
                "plan_update",
                json!({ "plan": { "type": "items", "planId": "p", "entries": entries } }),
            )
        };
        let unnamed = if v2 {
            json!({ "type": "diff", "changes": [{ "path": 5, "operation": "add" }] })
        } else {
            json!({ "type": "diff", "path": 5, "newText": "y" })
        };
        let mut steps = begun(v2);
        steps.extend([
            says("m", "Hello world"),
            update(
                "agent_message",
                json!({ "messageId": "m", "content": [text("Hello"), { "type": "text", "text": 5 }] }),
            ),
            update(
                "agent_message",
                json!({ "messageId": "m", "content": [text("Hello"), 5] }),
            ),
            tells_call(
                v2,
                true,
                "t1",
                json!({ "title": "Write", "kind": "edit", "status": "in_progress",
                    "content": [adds(v2, "/work/a")],
                    "locations": [{ "path": "/work/a", "line": 3 }] }),
            ),
            tells_call(v2, false, "t1", json!({ "content": [unnamed] })),
            tells_call(v2, false, "t1", json!({ "content": [adds(v2, "/work/b"), unnamed] })),
            tells_call(v2, false, "t1", json!({ "content": [adds(v2, "/work/b"), null] })),
            tells_call(
                v2,
                false,
                "t1",
                json!({ "content": [adds(v2, "/work/b"),
                    { "type": "content", "content": { "type": "text", "text": 5 } }] }),
            ),
            tells_call(
                v2,
                false,
                "t1",
                json!({ "locations": [{ "path": "/work/b" }, { "path": 5 }] }),
            ),
            plan(json!([step("A"), step("B")])),
            plan(json!([step("A"), { "content": 5 }])),
            plan(json!([step("A"), null])),
            tells_call(v2, false, "t1", json!({ "status": "completed" })),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let told = telling(steps, vec![line("go"), Event::InputClosed], vec![]);
        told.held.as_ref().unwrap();
        let change = if v2 {
            "add /work/a"
        } else {
            r#"/work/a is "x\n""#
        };
        let call = |begins: &str, status: &str| {
            format!("{begins} t1 {status} edit \"Write\" at /work/a:3 shows [{change}]")
        };
        let expected = [
            r#"text m + ["Hello world"]"#.to_owned(),
            call("call", "in_progress"),
            format!("changes t1 [{change}]"),
            r#"plan p ["A" Low Pending, "B" Low Pending]"#.to_owned(),
            call("call again", "completed"),
            "end end_turn".to_owned(),
        ];
        assert_eq!(
            told.events,
            expected.map(|said| format!("fake s1 1: {said}")),
            "{}",
            told.drawn
        );
        // The call that began behind it ends its line.
        assert_eq!(answers_of(&told.record, "text"), [json!("Hello world\n")]);
        assert_eq!(answers_of(&told.record, "files"), [json!(["/work/a"])]);
    }
}

// ⚠ A message told whole takes the place of what was said under its id. One
// that names no message can take the place of none: it is more of what its
// agent says, to whoever is told of the chat as on the screen and in what is
// kept. Null takes nothing back there, nor of a message that was never told.
#[test]
fn a_message_told_whole_that_names_none_takes_no_place() {
    let text = |text: &str| json!({ "type": "text", "text": text });
    for v2 in [false, true] {
        let mut steps = begun(v2);
        steps.extend([
            update("agent_message", json!({ "content": text("A") })),
            update("agent_message", json!({ "content": [text("B")] })),
            update(
                "agent_message",
                json!({ "messageId": 5, "content": text("C") }),
            ),
            update("agent_message", json!({ "content": null })),
            update("agent_message", json!({ "content": [] })),
            update(
                "agent_message",
                json!({ "messageId": "never", "content": null }),
            ),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let told = telling(steps, vec![line("go"), Event::InputClosed], vec![]);
        told.held.as_ref().unwrap();
        assert_eq!(
            told.events,
            [
                r#"text - + ["A"]"#,
                r#"text - + ["B"]"#,
                r#"text - + ["C"]"#,
                "end end_turn",
            ]
            .map(|said| format!("fake s1 1: {said}")),
            "{}",
            told.drawn
        );
        assert_eq!(answers_of(&told.record, "text"), [json!("ABC")]);
        assert!(told.drawn.contains("\nABC\n"), "{}", told.drawn);
    }
}

// A request to allow something that names no session, or that nobody can
// read, is no word that its agent has the session either: where the agent
// then answers that it is gone, it is given another.
#[test]
fn a_request_nobody_can_read_hides_no_lost_session() {
    let request = |id: &str, params: serde_json::Value| {
        Step::Send(json!({ "jsonrpc": "2.0", "id": id,
            "method": "session/request_permission", "params": params }))
    };
    for v2 in [false, true] {
        let mut steps = if v2 { opening_v2("Fake") } else { opening() };
        steps.extend([
            prompt("go"),
            request("q1", json!(null)),
            answered("q1", "cancelled", None),
            request("q2", json!({ "options": 5 })),
            answered("q2", "cancelled", None),
            request("q3", json!({ "toolCall": 5, "options": [] })),
            answered("q3", "cancelled", None),
            no_session(3, "s1"),
        ]);
        steps.extend(another(4, "s2", json!([])));
        steps.push(Step::UntilInputCloses);
        let cues = vec![(
            "Resource not found",
            vec![line("/usage"), Event::InputClosed],
        )];
        let told = telling(steps, vec![line("go")], cues);
        told.held.as_ref().unwrap();
        assert_eq!(
            told.only(&["failed", "end"]),
            [r#"failed -32002 "Resource not found""#],
            "{}",
            told.drawn
        );
        assert!(told.drawn.contains("opening another"), "{}", told.drawn);
    }
}
