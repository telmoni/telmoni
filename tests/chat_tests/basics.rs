//! A chat with one agent: what is drawn, permission requests, interrupts and an agent that stops.

use super::*;

// A whole chat: text streamed in pieces, a command named only by a later
// update with what it printed, a file change, and a second line typed
// during the first turn held and sent after it.
#[test]
fn a_chat_draws_text_commands_and_changes_in_order() {
    let mut steps = opening();
    steps.extend([
        prompt("first"),
        chunk("Hel"),
        chunk("lo"),
        update(
            "tool_call",
            json!({ "toolCallId": "t1", "kind": "execute", "title": "Terminal",
            "status": "pending", "rawInput": {} }),
        ),
        update(
            "tool_call_update",
            json!({ "toolCallId": "t1", "title": "ls",
            "rawInput": { "command": "ls" } }),
        ),
        update(
            "tool_call_update",
            json!({ "toolCallId": "t1", "status": "completed",
            "rawOutput": "a.txt\nb.txt" }),
        ),
        update(
            "tool_call",
            json!({ "toolCallId": "t2", "kind": "edit", "title": "Edit a.txt",
            "status": "completed", "content": [{ "type": "diff", "path": "a.txt",
                "oldText": "old\nsame\n", "newText": "new\nsame\n" }] }),
        ),
        update(
            "tool_call",
            json!({ "toolCallId": "t3", "kind": "execute", "title": "make",
            "status": "failed", "rawInput": { "command": "make" } }),
        ),
        chunk("Done."),
        done(3, "end_turn"),
        prompt("second"),
        chunk("Two\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("first")],
        vec![("Hel", vec![line("second"), Event::InputClosed])],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nHello\n$ ls\n  a.txt\n  b.txt\n· Edit a.txt\n± a.txt\n  - old\n  + new\n\
         $ make\n  (failed)\nDone.\nTwo\n"
    );
}

// While the writer waits for permission, /runs and /stop stay available and /memory cannot run.
#[test]
fn a_permission_request_waits_for_an_answer() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        permission("p1", "Write notes.txt"),
        answered("p1", "selected", Some("always")),
        chunk("written"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            (
                "3) Reject\n",
                vec![
                    line("/runs"),
                    line("/stop 1"),
                    line("/memory"),
                    line("maybe"),
                ],
            ),
            ("(answer with one of the numbers)\n", vec![line("2")]),
            ("written", vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n? Write notes.txt\n  1) Allow   2) Always allow   3) Reject\n\
         Writer · Fake · needs permission  go\n\
         (no active review or run with that number; /runs lists them)\n\
         (answer with one of the numbers)\n\
         (answer with one of the numbers)\nwritten\n"
    );
}

// An interrupt during a turn cancels it and refuses the permission it was
// waiting on; the turn ends when the agent says so, and a second interrupt
// ends the chat.
#[test]
fn an_interrupt_stops_the_turn_then_the_chat() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        chunk("working"),
        permission("p1", "Run tests"),
        expect_all(&[r#""method":"session/cancel""#, r#""sessionId":"s1""#]),
        answered("p1", "cancelled", None),
        done(3, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("3) Reject\n", vec![Event::Interrupt]),
            ("(stopped)\n", vec![Event::Interrupt]),
        ],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nworking\n? Run tests\n  1) Allow   2) Always allow   3) Reject\n\
         (stopping this turn; interrupt again to end the chat)\n(stopped)\n"
    );
}

// An agent that will not stop its turn does not hold the chat: the second
// interrupt ends it.
#[test]
fn a_second_interrupt_ends_a_chat_whose_agent_will_not_stop() {
    let mut steps = opening();
    steps.extend([prompt("go"), chunk("working"), Step::UntilInputCloses]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("working", vec![Event::Interrupt]),
            ("interrupt again", vec![Event::Interrupt]),
        ],
    );
    held.unwrap();
    assert!(drawn.ends_with("to end the chat)\n"), "{drawn}");
}

// With the person's input already ended, what the agent asks is refused
// unshown; ended while a request is shown, that request is refused. Either
// way the turn finishes.
#[test]
fn input_that_has_ended_refuses_permission_and_the_turn_finishes() {
    let turn = || {
        let mut steps = opening();
        steps.extend([
            prompt("go"),
            chunk("one"),
            permission("p1", "Delete it"),
            answered("p1", "cancelled", None),
            chunk(" two"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        steps
    };
    let (held, drawn) = chat(turn(), vec![line("go"), Event::InputClosed], vec![]);
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\none two\n");

    let (held, drawn) = chat(
        turn(),
        vec![line("go")],
        vec![("3) Reject\n", vec![Event::InputClosed])],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\none\n? Delete it\n  1) Allow   2) Always allow   3) Reject\n two\n"
    );
}

// An agent that dies mid-turn ends the chat with an error, the line closed.
#[test]
fn an_agent_that_dies_ends_the_chat() {
    let mut steps = opening();
    steps.extend([prompt("go"), chunk("half"), Step::Exit(3)]);
    let (held, drawn) = chat(steps, vec![line("go")], vec![]);
    assert_eq!(held.unwrap_err().to_string(), "the agent stopped");
    assert_eq!(drawn, "Fake 1.0\nhalf\n");
}

// A turn the agent refuses, or ends for a reason of its own, is said and
// the chat goes on.
#[test]
fn a_refused_turn_is_said_and_the_chat_goes_on() {
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32603, "message": "usage limit\u{1b}[31m reached" } })),
        prompt("two"),
        chunk("cut"),
        done(4, "max_tokens"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("one"), line("two"), Event::InputClosed],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(the agent could not answer: usage limit[31m reached)\ncut\n\
         (stopped: the model reached its output limit)\n"
    );
}

// An agent that needs a sign-in is named as signed out, and nothing offers
// to sign in for the person.
#[test]
fn an_agent_that_is_signed_out_says_so() {
    let steps = vec![
        expect(r#""method":"initialize""#),
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": 1,
            "authMethods": [{ "id": "chatgpt", "name": "Sign in" }] } }),
        ),
        expect(r#""method":"session/new""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 2,
            "error": { "code": -32000, "message": "Authentication required" } })),
        Step::UntilInputCloses,
    ];
    let (held, drawn) = chat(steps, vec![line("go")], vec![]);
    assert_eq!(
        held.unwrap_err().to_string(),
        "the agent is not signed in: sign in with the agent's own program, then start the chat again"
    );
    assert_eq!(drawn, "");
}

// What a command printed is drawn once, and what a tool read is not drawn.
#[test]
fn a_tools_text_is_drawn_once_and_what_it_read_is_not() {
    let text =
        |text: &str| json!([{ "type": "content", "content": { "type": "text", "text": text } }]);
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        update(
            "tool_call",
            json!({ "toolCallId": "t1", "kind": "execute", "title": "ls", "status": "completed",
            "rawInput": { "command": "ls" }, "content": text("a.txt"), "rawOutput": "a.txt" }),
        ),
        update(
            "tool_call",
            json!({ "toolCallId": "t2", "kind": "read", "title": "Read a.txt",
            "status": "completed", "content": text("secret contents"), "rawOutput": "private bytes" }),
        ),
        update(
            "tool_call_update",
            json!({"toolCallId":"t2","_meta":{ "telmoni.dev/terminal-output-change":"late private bytes" }}),
        ),
        update(
            "tool_call",
            json!({ "toolCallId": "t3", "kind":"execute", "title":"Build","rawInput":{"command":"build"},
                "content":text("starting"),"rawOutput":"finished" }),
        ),
        update("tool_call_update", json!({"toolCallId":"t3","status":"completed"})),
        update("tool_call_update", json!({"toolCallId":"t3","status":"completed","content":text("starting"),"rawOutput":"finished"})),
        chunk("Done."),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(steps, vec![line("go"), Event::InputClosed], vec![]);
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n$ ls\n  a.txt\n· Read a.txt\n$ build\n  starting\n  finished\nDone.\n"
    );
}
