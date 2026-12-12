//! An agent's modes.

use super::*;

/// A session's options: a model, and its modes with `current` chosen, in
/// two groups.
fn with_modes(current: &str) -> serde_json::Value {
    let mut options = offering("alpha", &[("alpha", "Alpha")]);
    options.as_array_mut().unwrap().push(json!(
        { "id": "mode", "name": "Mode", "category": "mode", "type": "select",
          "currentValue": current, "options": [
            { "group": "careful", "name": "Careful", "options": [
                { "value": "ask", "name": "Ask First", "description": "Asks before\nit writes" },
            ] },
            { "group": "free", "name": "Free", "options": [
                { "value": "auto", "name": "Auto" },
                { "value": "plan", "name": "Plan Only",
                  "description": "Writes\u{1b}[2J nothing" },
            ] },
        ] }
    ));
    options
}

// `/mode` shows the working agent's modes, the chosen one marked, each with
// what the agent says of it; a number or a name picks one, asked through the
// session option that holds them, and the chat says the mode the agent
// answers with, or the one asked for when it agrees and says no more.
#[test]
fn the_mode_list_is_shown_and_a_mode_picked() {
    let mut steps = opening();
    steps.pop();
    steps.extend([
        // Said both ways at once, as adapters do: the option is the one used.
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "s1",
            "configOptions": with_modes("ask"),
            "modes": { "currentModeId": "old",
                "availableModes": [{ "id": "old", "name": "Old" }] } } }),
        ),
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""sessionId":"s1""#,
            r#""configId":"mode""#,
            r#""value":"auto""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": with_modes("auto") } })),
        prompt("go"),
        chunk("in auto"),
        done(4, "end_turn"),
        expect_all(&[r#""configId":"mode""#, r#""value":"plan""#]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 5, "result": { "configOptions": [] } })),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/mode"),
            line("/mode 2"),
            line("go"),
            line(" /mode  plan-only "),
            line("/mode"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         Fake\n* 1) Ask First  (ask): Asks before it writes\n  2) Auto  (auto)\n\
         \x20 3) Plan Only  (plan): Writes[2J nothing\n\
         /mode <number> changes the mode.\n\
         (mode: Auto)\nin auto\n(mode: Plan Only)\n\
         Fake\n  1) Ask First  (ask): Asks before it writes\n  2) Auto  (auto)\n\
         * 3) Plan Only  (plan): Writes[2J nothing\n\
         /mode <number> changes the mode.\n"
    );
}

// Modes an agent gives as the session's own, in no option, are changed as
// the session's mode; and a mode the agent moves to by itself is said, once
// however often it says so.
#[test]
fn a_mode_that_is_the_sessions_own_is_changed_as_its_mode() {
    let moved = |mode: &str| update("current_mode_update", json!({ "currentModeId": mode }));
    let mut steps = opening();
    steps.pop();
    steps.extend([
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "s1",
            "modes": { "currentModeId": "ask", "availableModes": [
                { "id": "ask", "name": "Ask First" },
                { "id": "plan", "name": "Plan", "description": "Writes nothing" },
            ] } } }),
        ),
        expect_all(&[
            r#""method":"session/set_mode""#,
            r#""sessionId":"s1""#,
            r#""modeId":"plan""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3, "result": {} })),
        prompt("go"),
        moved("ask"),
        moved("ask"),
        chunk("asking again"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/mode PLAN"),
            line("go"),
            line("/mode"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(mode: Plan)\n(mode: Ask First)\nasking again\n\
         Fake\n* 1) Ask First  (ask)\n  2) Plan  (plan): Writes nothing\n\
         /mode <number> changes the mode.\n"
    );
}

// A mode an agent moves to while another agent works is kept and not said:
// the mode said is the working agent's.
#[test]
fn a_mode_an_idle_agent_moves_to_is_kept_and_not_said() {
    let mut first = vec![shell("/usr/bin/mkfifo moved told")];
    first.extend(opening());
    first.pop();
    first.extend([
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": 2, "result": { "sessionId": "s1",
            "modes": { "currentModeId": "ask", "availableModes": [
                { "id": "ask", "name": "Ask First" },
                { "id": "plan", "name": "Plan" },
            ] } } }),
        ),
        prompt("one"),
        chunk("first"),
        done(3, "end_turn"),
        // Read once the other agent has its prompt, and so is the one working.
        shell("/bin/cat moved >/dev/null"),
        update("current_mode_update", json!({ "currentModeId": "plan" })),
        // The chat answers this only after it has taken the mode.
        permission("p", "Edit"),
        answered("p", "cancelled", None),
        shell("echo go >told"),
        expect_all(&[r#""method":"session/prompt""#, r#""text":"back""#]),
        chunk("third"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect_all(&[r#""method":"session/prompt""#, r#""text":"two""#]),
        shell("echo go >moved"),
        shell("/bin/cat told >/dev/null"),
        chunk("second"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other", "Other", second)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![
            line("one"),
            line("/other = two"),
            line("yes"),
            line("/fake back"),
            line("/mode"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    let drawn = counted(&drawn);
    assert!(!drawn.contains("(mode:"), "{drawn}");
    assert!(
        drawn.ends_with(
            "(now Other; sent N characters to catch it up)\nsecond\n\
             (now Fake; sent N characters to catch it up)\nthird\n\
             Fake\n  1) Ask First  (ask)\n* 2) Plan  (plan)\n\
             /mode <number> changes the mode.\n"
        ),
        "{drawn}"
    );
}

// A pick that names no mode, or more than one, or the mode already chosen,
// changes nothing and says so; a mode's id picks it though another mode is
// called the same. A change the agent refuses is said, as is one
// it answers by keeping its mode; a mode it says in its own word and again
// in its answer is said once; and an agent with no modes says it has none.
#[test]
fn a_pick_that_names_no_one_mode_changes_nothing() {
    let modes = |current: &str| {
        json!([{ "id": "m", "name": "Mode", "category": "mode", "type": "select",
            "currentValue": current, "options": [
                { "value": "ask", "name": "Ask First" },
                { "value": "p1", "name": "Plan" },
                { "value": "p2", "name": "plan" },
                { "value": "x", "name": "P1" },
            ] }])
    };
    let mut steps = opening_offering(modes("ask"));
    steps.extend([
        expect_all(&[r#""configId":"m""#, r#""value":"p1""#]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32602, "message": "not\u{1b}[31m now" } })),
        expect(r#""value":"p1""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 4,
            "result": { "configOptions": modes("ask") } })),
        expect(r#""value":"p2""#),
        update("current_mode_update", json!({ "currentModeId": "p2" })),
        update(
            "config_option_update",
            json!({ "configOptions": modes("p2") }),
        ),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 5,
            "result": { "configOptions": modes("p2") } })),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/mode 5"),
            line("/mode 0"),
            line("/mode nothing"),
            line("/mode plan"),
            line("/mode ask"),
            line("/modes"),
            line("/mode p1"),
            line("/mode 2"),
            line("/mode 3"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(no mode `5` here: /mode lists them)\n\
         (no mode `0` here: /mode lists them)\n\
         (no mode `nothing` here: /mode lists them)\n\
         (`plan` could be more than one mode: /mode lists them, to pick by number)\n\
         (already in Ask First)\n\
         (no agent or model is called `modes`: /model lists them; nothing was sent)\n\
         (the agent did not change the mode: not[31m now)\n\
         (the agent kept the mode Ask First)\n(mode: plan)\n"
    );

    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, drawn) = chat(
        steps,
        vec![line("/mode"), line("/mode 1"), Event::InputClosed],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nFake offers no choice of mode.\n(this agent offers no choice of mode)\n"
    );
}
