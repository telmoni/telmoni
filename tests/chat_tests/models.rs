//! Models, what a turn used, and what an agent says it can do when asked.

use super::*;

// `/model` shows this agent's models, the chosen one marked, and a number or
// an id picks one: the agent is asked through the session option that holds
// them, nothing else is sent until it answers, and the chat says which model
// answers from then on.
#[test]
fn the_model_list_is_shown_and_a_model_picked() {
    let models = [("alpha", "Alpha"), ("beta", "Beta 2"), ("gamma", "gamma")];
    let mut steps = opening_offering(offering("alpha", &models));
    steps.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""sessionId":"s1""#,
            r#""configId":"model""#,
            r#""value":"beta""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("beta", &models) } })),
        prompt("go"),
        chunk("from beta"),
        done(4, "end_turn"),
        expect_all(&[r#""configId":"model""#, r#""value":"gamma""#]),
        // It agrees and says no more: the model is the one asked for.
        Step::Send(json!({ "jsonrpc": "2.0", "id": 5, "result": { "configOptions": [] } })),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/model"),
            line("/model 2"),
            line("go"),
            line(" /model  gamma "),
            line("/model"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         Fake\n* 1) Alpha  (alpha)\n  2) Beta 2  (beta)\n  3) gamma\n\
         /model <number> changes the model.\n\
         (model: Beta 2)\nfrom beta\n(model: gamma)\n\
         Fake\n  1) Alpha  (alpha)\n  2) Beta 2  (beta)\n* 3) gamma\n\
         /model <number> changes the model.\n"
    );
}

// A pick that names no model changes nothing and says so, as does one for
// the model already chosen; an agent that offers no choice says that. A line
// that names no agent or model is not sent, unless it starts with one of the
// agent's own commands, which goes to it as typed.
#[test]
fn a_pick_that_names_no_model_changes_nothing() {
    let mut steps = opening_offering(offering("alpha", &[("alpha", "Alpha"), ("beta", "Beta")]));
    steps.extend([
        update(
            "available_commands_update",
            json!({ "availableCommands": [{ "name": "compact", "description": "x" }] }),
        ),
        // Drawn once the commands are known, and the lines follow it.
        chunk("ready"),
        prompt("/compact now"),
        chunk("ok"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![],
        vec![(
            "ready",
            vec![
                line("/model 3"),
                line("/model 0"),
                line("/model Delta"),
                line("/model alpha"),
                line("/models please"),
                line("/compact now"),
                Event::InputClosed,
            ],
        )],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nready\n(no model `3` here: /model lists them)\n\
         (no model `0` here: /model lists them)\n\
         (no agent or model is called `Delta`: /model lists them; nothing was sent)\n\
         (already on Alpha)\n\
         (no agent or model is called `models`: /model lists them; nothing was sent)\nok\n"
    );

    let mut steps = opening();
    steps.extend([
        prompt("go"),
        chunk("ok"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/model"),
            line("/model 1"),
            line("go"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\nFake offers no choice of model.\n(this agent offers no choice of model)\nok\n"
    );
}

// A change the agent refuses is said, as is one it answers by keeping the
// model it had; a model the agent changes by itself is said, and said once
// when its answer to a change follows its own word of it.
#[test]
fn a_change_of_model_is_said_as_the_agent_answers_it() {
    let models = [("alpha", "Alpha"), ("beta", "Beta")];
    let says = |current: &str| {
        update(
            "config_option_update",
            json!({ "configOptions": offering(current, &models) }),
        )
    };
    let mut steps = opening_offering(offering("alpha", &models));
    steps.extend([
        expect(r#""value":"beta""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32602, "message": "no such\u{1b}[31m model" } })),
        expect(r#""value":"beta""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 4,
            "result": { "configOptions": offering("alpha", &models) } })),
        expect(r#""value":"beta""#),
        says("beta"),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 5,
            "result": { "configOptions": offering("beta", &models) } })),
        prompt("go"),
        says("alpha"),
        chunk("back on alpha"),
        done(6, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/model beta"),
            line("/model beta"),
            line("/model beta"),
            line("go"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(the agent did not change the model: no such[31m model)\n\
         (the agent kept the model Alpha)\n(model: Beta)\n(model: Alpha)\nback on alpha\n"
    );
}

// The model list shows the person's other agents under this one's: one not
// signed in with the step that fixes it, one that does not say, one that
// could not be asked, and one that is ready with how to chat with it. At a
// terminal that takes colour, the models of one that is not ready are
// dimmed. A pick of the model of one that is signed out changes nothing
// and says why.
#[test]
fn the_model_list_shows_the_other_agents_and_dims_what_cannot_be_used() {
    let others = || {
        vec![
            other("codex-acp", "Codex", SignIn::SignedOut, Some("sol")),
            other("mine", "mine", SignIn::SignedOut, None),
            other("quiet", "Quiet\u{1b}[2J", SignIn::Unknown, Some("q")),
            other("local", "Local", SignIn::NotNeeded, Some("l1")),
            Other {
                id: "gone".to_owned(),
                name: "gone".to_owned(),
                said: Err("it is no longer found on this machine".to_owned()),
                sign_in_with: None,
            },
        ]
    };
    let listed = |colour: bool| {
        let mut steps = opening_offering(offering("alpha", &[("alpha", "Alpha")]));
        steps.push(Step::UntilInputCloses);
        let (held, drawn, hints) = chat_with_others(
            steps,
            vec![line("/model"), line("/model sol"), Event::InputClosed],
            vec![],
            Some(vec![]),
            (Duration::ZERO, colour),
            &others,
        );
        held.unwrap();
        assert_eq!(drawn, "Fake 1.0\n");
        hints
    };
    let plain = "Fake\n* 1) Alpha  (alpha)\n/model <number> changes the model.\n\
         Sign in to Codex to use these: codex login\n    SOL  (sol)\n\
         Sign in to mine to use these, with the agent's own program\n\
         Quiet[2J does not say whether it is signed in: /quiet tries it\n    Q  (q)\n\
         Local is ready: /local moves the chat to it\n    L1  (l1)\n\
         gone could not be asked: it is no longer found on this machine\n\
         (Sign in to Codex to use these: codex login; nothing was sent)\n";
    assert_eq!(listed(false), plain);
    let dimmed = plain
        .replace("    SOL  (sol)", "\u{1b}[2m    SOL  (sol)\u{1b}[22m")
        .replace("    Q  (q)", "\u{1b}[2m    Q  (q)\u{1b}[22m");
    assert_eq!(listed(true), dimmed);
}

// At a terminal, a turn whose agent says what it used is followed by its
// tokens, the chat's so far, and the plan's limit as the agent last reported
// it; a turn it says nothing of is followed by nothing, and with no terminal
// nothing is added to the chat.
#[test]
fn a_turn_is_followed_by_what_the_agent_says_it_used() {
    // Half an hour clear of the hour either side, so the wait cannot tip it.
    let resets = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 50 * 3600
        + 1800;
    let ended = |id: u64, usage: serde_json::Value| {
        Step::Send(json!({ "jsonrpc": "2.0", "id": id,
            "result": { "stopReason": "end_turn", "usage": usage } }))
    };
    let steps = || {
        let mut steps = opening();
        steps.extend([
            prompt("one"),
            chunk("first"),
            ended(
                3,
                json!({ "totalTokens": 17202, "inputTokens": 3501, "outputTokens": 5,
                    "cachedReadTokens": 13696, "cachedWriteTokens": 0 }),
            ),
            prompt("two"),
            update(
                "usage_update",
                json!({ "used": 5, "size": 10, "_meta": { "_claude/rateLimit": {
                    "status": "allowed", "rateLimitType": "seven_day",
                    "unifiedWindows": { "seven_day": { "utilization": 0.11, "resetsAt": resets } },
                } } }),
            ),
            chunk("second"),
            ended(
                4,
                json!({ "totalTokens": 999, "inputTokens": 990, "outputTokens": 9 }),
            ),
            prompt("three"),
            chunk("third"),
            done(5, "end_turn"),
            Step::UntilInputCloses,
        ]);
        steps
    };
    let typed = || vec![line("one"), line("two"), line("three"), Event::InputClosed];
    let (held, drawn, hints) = chat_at_a_terminal(steps(), typed(), vec![], Some(vec![]));
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\nfirst\nsecond\nthird\n");
    assert_eq!(
        hints,
        "(17.2k tokens: 3.5k in, 5 out, 13.7k cached · 17.2k this chat)\n\
         (999 tokens: 990 in, 9 out · 18.2k this chat · \
         plan: 11% of the seven day limit, resets in 2d 2h)\n"
    );
    let (held, drawn) = chat(steps(), typed(), vec![]);
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\nfirst\nsecond\nthird\n");
}

/// Long enough that a test waiting on it has plainly hung.
const PATIENT: Patience = Patience {
    answers: Duration::from_secs(60),
    sign_in: Duration::from_secs(60),
};

/// Asks a stand-in playing `steps` what it can do, in a folder of its own.
fn ask_stand_in(steps: &[Step], patience: Patience) -> anyhow::Result<Said> {
    let dir = scratch();
    let script = dir.join("agent");
    plant_agent(&script, steps);
    let said = ask(&script, &[], &dir, None, patience);
    let _ = std::fs::remove_dir_all(&dir);
    said
}

// A sign-in notification written with a downgrade reply belongs to the first version.
#[test]
fn a_second_version_offer_preserves_the_next_frame_on_downgrade() {
    let steps = [
        expect(r#""protocolVersion":2"#),
        shell(
            r#"printf '{"jsonrpc":"2.0","id":"%s","result":{"protocolVersion":1,"agentCapabilities":{"auth":{"status":{}}}}}\n%s\n' "$id1" '{"jsonrpc":"2.0","method":"auth/status_update","params":{"state":"authenticated"}}'"#,
        ),
        expect(r#""method":"auth/status""#),
        Step::Send(json!({"jsonrpc":"2.0", "id":2, "result":{"state":"unknown"}})),
        Step::UntilInputCloses,
    ];
    assert_eq!(
        ask_stand_in(&steps, PATIENT).unwrap().sign_in,
        SignIn::SignedIn
    );
}

// An initialize refusal reaches its caller before EOF; later frames have no negotiated version.
#[test]
fn a_second_version_offer_that_is_refused_closes_after_the_error() {
    let dir = scratch();
    let script = dir.join("agent");
    plant_agent(
        &script,
        &[
            expect(r#""protocolVersion":2"#),
            shell(
                r#"printf '{"jsonrpc":"2.0","id":"%s","error":{"code":-32603,"message":"fixture refusal"}}\n%s\n' "$id1" '{"jsonrpc":"2.0","method":"auth/status_update","params":{"state":"authenticated"}}'"#,
            ),
            Step::Exit(0),
        ],
    );
    let (send, receive) = channel();
    let mut agent = Agent::start(&script, &[], &dir, None, move |event| {
        let _ = send.send(event);
    })
    .unwrap();
    let requested = agent.request(acp::initialize()).unwrap();
    let next = || receive.recv_timeout(Duration::from_secs(5)).unwrap();
    let Incoming::Response {
        id,
        result: Err(why),
    } = next()
    else {
        panic!("expected initialize refusal")
    };
    assert_eq!(id, requested);
    assert_eq!(
        (why.code, why.message.as_str()),
        (-32603, "fixture refusal")
    );
    assert_eq!(next(), Incoming::Closed);
    agent.stop();
    let _ = std::fs::remove_dir_all(dir);
}

// An agent asked what it can do says its version, whether it is signed in,
// and the models and modes a session would start with, its models in groups
// or not; no session is opened, and the account it names is not kept.
#[test]
fn an_agent_is_asked_what_it_can_do() {
    let grouped = json!([{ "id": "m", "name": "Model", "category": "model", "type": "select",
        "currentValue": "b", "options": [
            { "group": "fast", "name": "Fast", "options": [{ "value": "a", "name": "A" }] },
            { "group": "deep", "name": "Deep",
              "options": [{ "value": "b", "name": "B" }, { "value": "c", "name": "C" }] },
        ] }]);
    let choice = |id: &str, name: &str| Choice {
        id: id.to_owned(),
        name: name.to_owned(),
        about: None,
    };
    let said = ask_stand_in(&asked("authenticated", grouped), PATIENT).unwrap();
    assert_eq!(
        said,
        Said {
            version: Some("1.0".to_owned()),
            sign_in: SignIn::SignedIn,
            models: Some(Offer {
                current: "b".to_owned(),
                choices: vec![choice("a", "A"), choice("b", "B"), choice("c", "C")],
            }),
            modes: Some(Offer {
                current: "ask".to_owned(),
                choices: vec![choice("ask", "Ask first"), choice("auto", "Auto")],
            }),
        }
    );
    assert!(!format!("{said:?}").contains("example.com"), "{said:?}");

    let mode = json!([{"id": "workflow", "name": "Workflow", "category": "mode", "type": "select",
        "currentValue": "plan", "options": [{"value": "plan", "name": "Plan"}]}]);
    let local = ask_stand_in(&asked("not_required", mode), PATIENT).unwrap();
    assert_eq!(local.sign_in, SignIn::NotNeeded);
    assert_eq!(
        local.modes,
        Some(Offer {
            current: "plan".to_owned(),
            choices: vec![choice("plan", "Plan")],
        })
    );
}

// An agent still finding out answers "unknown" and says a moment later: its
// later word is kept. One that never says stays unknown, never signed in;
// and one that refuses a session's options for want of a sign-in is signed
// out.
#[test]
fn an_agents_sign_in_is_what_it_last_said() {
    let mut later = asked("unknown", offering("alpha", &[("alpha", "Alpha")]));
    later.pop();
    later.extend([
        Step::Send(json!({ "jsonrpc": "2.0", "method": "auth/status_update",
            "params": { "state": "unauthenticated",
                "accounts": [{ "email": "person@example.com" }] } })),
        Step::UntilInputCloses,
    ]);
    let said = ask_stand_in(&later, PATIENT).unwrap();
    assert_eq!(said.sign_in, SignIn::SignedOut);
    assert_eq!(said.models.unwrap().current, "alpha");

    let never = Patience {
        sign_in: Duration::ZERO,
        ..PATIENT
    };
    for state in ["unknown", "a state of its own"] {
        let said = ask_stand_in(&asked(state, serde_json::Value::Null), never).unwrap();
        assert_eq!(
            (said.sign_in, said.models),
            (SignIn::Unknown, None),
            "{state}"
        );
    }

    let mut refused = asked("unknown", serde_json::Value::Null);
    refused.truncate(5);
    refused.extend([
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32000, "message": "Authentication required" } })),
        Step::UntilInputCloses,
    ]);
    let said = ask_stand_in(&refused, PATIENT).unwrap();
    assert_eq!((said.sign_in, said.models), (SignIn::SignedOut, None));
}

// An agent is asked only what it says it answers: one that names neither
// question hears neither, and its sign-in, models and modes stay unknown.
#[test]
fn an_agent_is_asked_only_what_it_says_it_answers() {
    let dir = scratch();
    let script = dir.join("agent");
    plant_agent(
        &script,
        &[
            expect(r#""method":"initialize""#),
            Step::Send(
                json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": 1,
                "agentCapabilities": { "auth": { "logout": {} },
                    "sessionCapabilities": { "list": {}, "options": null } } } }),
            ),
            shell("if IFS= read -r line; then echo heard > heard; fi"),
        ],
    );
    let said = ask(&script, &[], &dir, None, PATIENT).unwrap();
    assert_eq!(
        said,
        Said {
            version: None,
            sign_in: SignIn::Unknown,
            models: None,
            modes: None,
        }
    );
    assert!(!dir.join("heard").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

// An agent that cannot be asked says why: one that stops, one that does not
// answer in time, one on another version of the protocol, and a command
// that runs nothing.
#[test]
fn an_agent_that_cannot_be_asked_says_why() {
    let stopped = ask_stand_in(&[Step::Exit(3)], PATIENT).unwrap_err();
    assert_eq!(stopped.to_string(), "the agent stopped before it answered");

    let at_once = Patience {
        answers: Duration::ZERO,
        ..PATIENT
    };
    let silent = ask_stand_in(&[Step::UntilInputCloses], at_once).unwrap_err();
    assert_eq!(
        silent.to_string(),
        "the agent did not answer initialize in 0 seconds"
    );

    let other = ask_stand_in(
        &[
            expect(r#""method":"initialize""#),
            Step::Send(json!({ "jsonrpc": "2.0", "id": 1, "result": { "protocolVersion": 3 } })),
            Step::UntilInputCloses,
        ],
        PATIENT,
    )
    .unwrap_err();
    assert_eq!(
        other.to_string(),
        "the agent refused initialize: Invalid request: unsupported ACP protocol version 3; this \
         endpoint only supports ACP protocol version 2"
    );

    let dir = scratch();
    let missing = ask(&dir.join("nothing"), &[], &dir, None, PATIENT).unwrap_err();
    assert!(missing.to_string().starts_with("starting /"), "{missing}");
    let _ = std::fs::remove_dir_all(&dir);
}
