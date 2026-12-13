//! Moving the chat between agents, reviews beside the writer, and what each agent is told.

use super::*;

// A line that names another agent starts it, shows what it would be sent to
// catch up, and on a yes sends that and the message; the chat says who works
// now. Going back to the first agent sends it what it missed without asking
// again, and the record keeps every turn signed, in a file its owner alone
// can read.
#[test]
fn the_chat_moves_to_another_agent_with_what_it_missed() {
    let models = [("alpha", "Alpha"), ("beta", "Beta")];
    let mut first = opening_offering(offering("alpha", &models));
    first.extend([
        prompt("fix the bug"),
        update(
            "tool_call",
            json!({ "toolCallId": "t1", "title": "Edit", "kind": "edit", "status": "completed",
                "content": [{ "type": "diff", "path": "src/a.rs", "oldText": "a", "newText": "b" }] }),
        ),
        chunk("done fixing"),
        done(3, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            "The developer, to Other: review it",
            r"Other answered, in full:\nlooks fine",
            r#""text":"back to you""#,
        ]),
        chunk("ok"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            r"The developer's opening message:\nfix the bug",
            "An agent's proposal needs the developer's agreement",
            "Files the agents reported changing during this chat:",
            r"Fake · Alpha answered, in full:\ndone fixing",
            "src/a.rs (by Fake · Alpha)",
            "one.jsonl",
            r#""text":"review it""#,
        ]),
        chunk("looks fine"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &Vec::new,
        recorded: true,
    };
    let (held, drawn, _, record) = chat_among(
        first,
        among,
        vec![
            line("fix the bug"),
            line("/other = review it"),
            line("yes"),
            line("/fake back to you"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    let drawn = counted(&drawn);
    let start = "Fake 1.0\n· Edit\n± src/a.rs\n  - a\n  + b\ndone fixing\n(starting Other)\n\
         Before your message, Other would be sent this to catch it up:\n";
    assert!(drawn.starts_with(start), "{drawn}");
    let end = "? Send it to Other? yes sends it with your message; no sends nothing, and Fake · Alpha stays\n\
         (now Other; sent N characters to catch it up)\nlooks fine\n\
         (now Fake · Alpha; sent N characters to catch it up)\nok\n";
    assert!(drawn.ends_with(end), "{drawn}");
    assert!(
        drawn.contains("  | The developer's opening message:\n  | fix the bug\n"),
        "{drawn}"
    );

    let record = lines_of_record(&record);
    let kept: Vec<&serde_json::Value> = record
        .iter()
        .filter(|line| line.get("by").is_some())
        .collect();
    assert_eq!(
        kept,
        [
            &json!({ "by": "developer", "to": "fake", "text": "fix the bug" }),
            &json!({ "by": "fake", "signed": "Fake · Alpha", "text": "done fixing",
                "files": ["src/a.rs"], "stopped": "end_turn" }),
            &json!({ "by": "developer", "to": "other-acp", "text": "review it" }),
            &json!({ "by": "other-acp", "signed": "Other", "text": "looks fine",
                "files": [], "stopped": "end_turn" }),
            &json!({ "by": "developer", "to": "fake", "text": "back to you" }),
            &json!({ "by": "fake", "signed": "Fake · Alpha", "text": "ok",
                "files": [], "stopped": "end_turn" }),
        ]
    );
    assert!(
        record
            .iter()
            .any(|line| line.get("approved") == Some(&json!("other-acp")))
    );
    let hand_overs = record
        .iter()
        .filter(|line| line.get("handOver").is_some())
        .count();
    assert_eq!(hand_overs, 2);
}

// A hand-over the person says no to sends nothing and leaves the first agent
// working; `/brief` shows what an agent would be sent before it is started;
// and an agent that cannot be started is said to be, the first one staying.
#[test]
fn a_hand_over_refused_or_an_agent_that_fails_leaves_the_chat_where_it_was() {
    let mut first = opening();
    first.extend([
        prompt("plan it"),
        chunk("a plan"),
        done(3, "end_turn"),
        prompt("go on"),
        chunk("going"),
        done(4, "end_turn"),
        prompt("still here"),
        chunk("yes"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut quiet = opening_as("Other", serde_json::Value::Null);
    quiet.push(Step::UntilInputCloses);
    let among = Among {
        seconds: vec![
            ("other-acp", "Other", quiet),
            ("broken-acp", "Broken", vec![Step::Exit(3)]),
        ],
        others: &Vec::new,
        recorded: true,
    };
    let (held, drawn, _, record) = chat_among(
        first,
        among,
        vec![
            line("plan it"),
            line("/brief other"),
            line("/other review it"),
            line("maybe"),
            line("no"),
            line("go on"),
            line("/broken hello"),
            line("still here"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(
        drawn.starts_with("Fake 1.0\na plan\nOther would be sent:\n  | (From Telmoni"),
        "{drawn}"
    );
    assert!(
        drawn.contains(
            "(answer yes or no)\n(nothing was sent; still Fake)\ngoing\n(starting Broken)\n\
             (Broken could not be started: the agent stopped before it began; still Fake)\nyes\n"
        ),
        "{drawn}"
    );
    assert!(!record.contains(r#""to":"other-acp""#), "{record}");
    assert!(!record.contains("handOver"), "{record}");
}

// A line can name another agent's model: the agent is started, the model
// chosen in its session, and then the message sent, with no hand-over when
// nothing has happened yet. A name two agents'
// models share sends nothing and says how to name each; `agent/model`
// names one.
#[test]
fn naming_another_agents_model_starts_it_on_that_model() {
    let models = [("alpha", "Alpha")];
    let mut first = opening_offering(offering("alpha", &models));
    first.push(Step::UntilInputCloses);
    let theirs = [("delta", "Delta"), ("gamma", "Gamma 2"), ("alpha", "Alpha")];
    let mut second = opening_as("Other", offering("delta", &theirs));
    second.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"gamma""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("gamma", &theirs) } })),
        expect_all(&[r#""method":"session/prompt""#, r#""text":"hi""#]),
        chunk("hello"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let others = || {
        vec![other_offering(
            "other-acp",
            "Other",
            SignIn::SignedIn,
            &theirs,
        )]
    };
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &others,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![
            line("/gamma-2 hi"),
            line("/alpha"),
            line("/fake/alpha"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    // Nothing had happened yet, so there was nothing to catch it up on.
    assert_eq!(
        drawn,
        "Fake 1.0\n(starting Other)\n(now Other · Gamma 2)\nhello\n\
         (`alpha` could be /fake/alpha or /other/alpha: name one of them; nothing was sent)\n\
         (now Fake · Alpha; what it missed goes with your next message)\n"
    );
}

// An agent whose model is changed while another works keeps its place
// among the agents in the chat, which are listed in the order they started.
#[test]
fn an_agent_keeps_its_place_when_its_model_is_changed_from_another() {
    let mut first = opening_offering(offering("alpha", &[("alpha", "Alpha")]));
    first.push(Step::UntilInputCloses);
    let theirs = [("delta", "Delta"), ("gamma", "Gamma 2")];
    let mut second = opening_as("Other", offering("delta", &theirs));
    second.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"gamma""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("gamma", &theirs) } })),
        Step::UntilInputCloses,
    ]);
    let mut third = opening_as("Third", offering("beta", &[("beta", "Beta")]));
    third.push(Step::UntilInputCloses);
    let others = || {
        vec![
            other_offering("other-acp", "Other", SignIn::SignedIn, &theirs),
            other_offering("third-acp", "Third", SignIn::SignedIn, &[("beta", "Beta")]),
        ]
    };
    let among = Among {
        seconds: vec![
            ("other-acp", "Other", second),
            ("third-acp", "Third", third),
        ],
        others: &others,
        recorded: false,
    };
    let (held, drawn, hints, _) = chat_among(
        first,
        among,
        vec![
            line("/other"),
            line("/third"),
            line("/fake"),
            line("/other/gamma"),
            line("/fake"),
            line("/model"),
            Event::InputClosed,
        ],
        vec![],
        Some(vec![]),
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(drawn.contains("(now Other · Gamma 2; "), "{drawn}");
    let other = hints
        .find("Other is in this chat: /other moves to it")
        .unwrap();
    let third = hints
        .find("Third is in this chat: /third moves to it")
        .unwrap();
    assert!(other < third, "{hints}");
}

// An agent moved to whose first turn fails leaves the chat with the agent
// that worked before, which the next line goes to, with how the turn ended.
#[test]
fn a_first_turn_that_fails_goes_back_to_the_agent_before() {
    let mut first = opening();
    first.extend([
        expect_all(&[
            "The developer, to Other: try it",
            r"Other answered, in full:\n(its turn ended: error: over its limit)",
            "This chat has no saved record to consult",
            r#""text":"then you""#,
        ]),
        chunk("still here"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect(r#""text":"try it""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32603, "message": "over its limit" } })),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![line("/other try it"), line("then you"), Event::InputClosed],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert_eq!(
        counted(&drawn),
        "Fake 1.0\n(starting Other)\n(now Other)\n\
         (the agent could not answer: over its limit)\n\
         (back to Fake: Other's first turn failed)\n\
         (Fake was sent N characters to catch it up)\nstill here\n"
    );
}

// A message given with a model the agent will not change to is not sent at
// all: never to a model the person did not name.
#[test]
fn a_message_for_a_model_the_agent_refuses_is_not_sent() {
    let models = [("alpha", "Alpha"), ("beta", "Beta")];
    let mut steps = opening_offering(offering("alpha", &models));
    steps.extend([
        expect(r#""value":"beta""#),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32602, "message": "not now" } })),
        prompt("plain"),
        chunk("on alpha"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("/beta = go"), line("plain"), Event::InputClosed],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(the agent did not change the model: not now)\n\
         (your message was not sent: the model you named is not the one in use)\non alpha\n"
    );
}

#[test]
fn help_is_local_and_the_next_message_reaches_the_agent() {
    let mut steps = opening();
    steps.extend([
        prompt("continue"),
        chunk("still here"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line(" /help "), line("continue"), Event::InputClosed],
        vec![],
    );
    held.unwrap();
    let listed = [
        "/model",
        "/brief <name>",
        "/remember <fact>",
        "/memory retire <number>",
    ];
    for text in listed.into_iter().chain(["Ctrl-C", "Ctrl-D", "still here"]) {
        assert!(drawn.contains(text), "{drawn}");
    }
}

#[test]
fn reviews_require_fresh_approval_and_run_beside_the_writer() {
    use telmoni::chat::reviews::Worker;
    let dir = scratch();
    let finished = dir.join("review-finished");
    let release = dir.join("release-review");
    support::fifo(&finished);
    support::fifo(&release);
    let mut writer = opening();
    writer.extend([
        prompt("write"),
        chunk("working on source\n"),
        expect(r#""method":"session/cancel""#),
        done(3, "cancelled"),
        expect_all(&[
            r#""text":"still writing""#,
            "review #1 answered, beginning:",
            "Review question: check the change",
            "review #2 answered, in full:",
        ]),
        shell(r#"case "$line" in *"Fake answered, in full:"*) exit 11;; esac"#),
        chunk("same session"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("writer"), &writer);
    let mut review = opening_offering(offering("small", &[("small", "Small")]));
    review.extend([
        prompt("check the change"),
        Step::Send(
            json!({"jsonrpc":"2.0","id":90,"method":"session/request_permission","params":{
                "sessionId":"s1","toolCall":{"toolCallId":"t1"},"options":[]}}),
        ),
        expect_all(&[r#""id":90"#, r#""outcome":"cancelled""#]),
        chunk("a finding"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    review.push(shell(
        "printf done > review-finished; read -r ok < release-review",
    ));
    plant_agent(&dir.join("review"), &review);
    let mut busy = opening();
    busy.extend([prompt("keep looking"), Step::UntilInputCloses]);
    plant_agent(&dir.join("busy"), &busy);
    let (tx, rx) = channel();
    let stopping = {
        let tx = tx.clone();
        std::thread::spawn(move || {
            assert_eq!(std::fs::read(finished).unwrap(), b"done");
            tx.send(line("/stop 1")).unwrap();
            std::fs::write(release, b"go\n").unwrap();
        })
    };
    let agent = Agent::start(&dir.join("writer"), &[], &dir, None, {
        let tx = tx.clone();
        move |msg| {
            let _ = tx.send(Event::Agent(0, msg));
        }
    })
    .unwrap();
    tx.send(line("write")).unwrap();
    let mut main = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [
            (
                "working on source",
                vec![line("/ask reviewer check the change")],
            ),
            ("a finding", vec![line("/ask reviewer keep looking")]),
            ("review #2 · stopped", vec![Event::Interrupt]),
            ("(stopped)", vec![line("still writing"), Event::InputClosed]),
        ]
        .into(),
    };
    let mut hints = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [(
            "review #2 · reviewer · model unreported",
            vec![line("/runs"), line("/stop 2")],
        )]
        .into(),
    };
    let shown = std::cell::Cell::new(None);
    let mut approve = |prompt: Option<telmoni::chat::Question>| {
        if prompt != shown.get()
            && let Some((time, "yes or no? ")) = prompt
        {
            tx.send(Event::Edited("no".into(), None)).unwrap();
            tx.send(Event::Edited("yes".into(), Some(time))).unwrap();
        }
        shown.set(prompt);
    };
    let launch = |id: &str, number, question: String| {
        assert!(shown.get().is_none(), "the editor still expects approval");
        assert_eq!(id, "reviewer");
        let cwd = dir.clone();
        let command = cwd.join(if number == 1 { "review" } else { "busy" });
        Ok(Worker::start(
            number,
            question,
            tx.clone(),
            move |_, sink| Ok((Agent::start(&command, &[], &cwd, None, sink)?, cwd)),
        ))
    };
    let record = dir.join("chat.jsonl");
    run(
        agent,
        &rx,
        &mut main,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut approve),
            names: None,
            board: None,
            settle: Duration::ZERO,
            colour: false,
        }),
        Place {
            cwd: &dir,
            first: "writer",
            agents: vec![("reviewer".into(), "Reviewer".into())],
            others: &Vec::new,
            start: &|_, _| anyhow::bail!("unexpected handoff"),
            review: &launch,
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: None,
            record: Some(record.clone()),
            files: None,
        },
    )
    .unwrap();
    let hints = String::from_utf8(hints.text).unwrap();
    assert!(hints.contains("Writer · Fake · working  write"), "{hints}");
    assert!(
        hints.contains("#2 · reviewer · model unreported · working  keep looking"),
        "{hints}"
    );
    let output = String::from_utf8(main.text).unwrap();
    assert!(
        output.contains("  | a finding\n[Writer · Fake]"),
        "{output}"
    );
    stopping.join().unwrap();
    assert!(hints.contains("(stopping review 1)"), "{hints}");
    assert!(
        output.contains("[reviewer · Small · review #1 · finished]"),
        "{output}"
    );
    assert!(output.contains("same session"), "{output}");
    let record = std::fs::read_to_string(record).unwrap();
    assert!(
        record.contains("a finding") && record.contains("reviewBy"),
        "{record}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_command_advertised_before_session_new_returns_is_available_on_the_first_line() {
    let mut steps = opening();
    let opened = steps.pop().unwrap();
    steps.extend([
        update(
            "available_commands_update",
            json!({"availableCommands": [{"name":"summarize","description":"Sums it up"}]}),
        ),
        Step::Send(json!({"jsonrpc":"2.0","method":"session/update","params":{
            "sessionId":"another-session","update":{
                "sessionUpdate":"available_commands_update","availableCommands":[]
            }
        }})),
        opened,
        prompt("/summarize"),
        chunk("command received"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (result, drawn) = chat(steps, vec![line("/summarize"), Event::InputClosed], vec![]);
    result.unwrap();
    assert!(drawn.contains("command received"), "{drawn}");
}

#[test]
fn choosing_agents_without_a_turn_keeps_the_last_confirmed_writer() {
    let mut first = opening();
    first.extend([
        prompt("continue"),
        chunk("still here"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut middle = opening_as("Middle", serde_json::Value::Null);
    middle.push(Step::UntilInputCloses);
    let mut last = opening_as("Last", serde_json::Value::Null);
    last.extend([
        prompt("try"),
        Step::Send(json!({"jsonrpc":"2.0","id":3,
        "error":{"code":-32603,"message":"declined"}})),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("middle", "Middle", middle), ("last", "Last", last)],
        others: &Vec::new,
        recorded: true,
    };
    let (result, drawn, _, record) = chat_among(
        first,
        among,
        vec![
            line("/middle"),
            line("/last try"),
            line("continue"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    result.unwrap();
    assert!(
        drawn.contains("(back to Fake: Last's first turn failed)"),
        "{drawn}"
    );
    assert!(drawn.contains("still here"), "{drawn}");
    let events = lines_of_record(&record);
    let rejected = events
        .iter()
        .find(|row| row["stage"] == "rejected")
        .unwrap();
    assert_eq!(rejected["working"], "fake");
}

#[test]
fn a_review_finishing_during_handoff_approval_goes_with_the_following_prompt() {
    use telmoni::chat::reviews::Worker;
    let dir = scratch();
    let release = dir.join("review-may-finish");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&release)
            .status()
            .unwrap()
            .success()
    );
    let mut writer = opening();
    writer.extend([
        prompt("begin"),
        chunk("opening done"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("writer"), &writer);
    let mut review = opening();
    review.extend([
        prompt("inspect"),
        shell("read -r ok < review-may-finish"),
        chunk("late finding"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("reviewer"), &review);
    let mut other = opening();
    other.extend([
        expect_all(&[r#""text":"review that""#, "opening done"]),
        shell(r#"case "$line" in *"late finding"*) exit 11;; esac"#),
        chunk("other ready"),
        done(3, "end_turn"),
        expect_all(&[r#""text":"what changed?""#, "late finding"]),
        shell(r#"case "$line" in *"other ready"*) exit 12;; esac"#),
        chunk("other caught up"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("other"), &other);
    let (tx, rx) = channel();
    let start = |id: &str, slot| {
        let tx = tx.clone();
        Agent::start(&dir.join(id), &[], &dir, None, move |msg| {
            let _ = tx.send(Event::Agent(slot, msg));
        })
    };
    let writer = start("writer", 0).unwrap();
    let launch = |_: &str, number, question| {
        let cwd = dir.clone();
        Ok(Worker::start(
            number,
            question,
            tx.clone(),
            move |_, sink| {
                Ok((
                    Agent::start(&cwd.join("reviewer"), &[], &cwd, None, sink)?,
                    cwd,
                ))
            },
        ))
    };
    let mut output = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [
            ("opening done", vec![line("/ask reviewer inspect")]),
            ("  | late finding", vec![line("yes")]),
            ("other ready", vec![line("what changed?")]),
            ("other caught up", vec![Event::InputClosed]),
        ]
        .into(),
    };
    let mut hints = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [(
            "review #1 · reviewer · model unreported · working",
            vec![line("/other review that")],
        )]
        .into(),
    };
    let mut last = None;
    let mut review_approved = false;
    let mut approve = |question: Option<telmoni::chat::Question>| {
        if question != last
            && let Some((time, "yes or no? ")) = question
        {
            if review_approved {
                std::fs::write(&release, b"go\n").unwrap();
            } else {
                tx.send(Event::Edited("yes".into(), Some(time))).unwrap();
                review_approved = true;
            }
        }
        last = question;
    };
    tx.send(line("begin")).unwrap();
    run(
        writer,
        &rx,
        &mut output,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut approve),
            names: None,
            board: None,
            settle: Duration::ZERO,
            colour: false,
        }),
        Place {
            cwd: &dir,
            first: "writer",
            agents: vec![
                ("reviewer".into(), "Reviewer".into()),
                ("other".into(), "Other".into()),
            ],
            others: &Vec::new,
            start: &start,
            review: &launch,
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: None,
            record: None,
            files: None,
        },
    )
    .unwrap();
    assert!(
        String::from_utf8(output.text)
            .unwrap()
            .contains("other caught up")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

// An agent that stops while its hand-over waits for a yes takes the question with it.
#[test]
fn a_recipient_that_stops_before_the_yes_takes_its_question_with_it() {
    let mut first = opening();
    first.extend([
        prompt("plan it"),
        chunk("a plan"),
        done(3, "end_turn"),
        prompt("yes"),
        chunk("still here"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    // It opens its session and stops.
    let gone = opening_as("Other", serde_json::Value::Null);
    let among = Among {
        seconds: vec![("other-acp", "Other", gone)],
        others: &Vec::new,
        recorded: true,
    };
    let (held, drawn, _, record) = chat_among(
        first,
        among,
        vec![line("plan it"), line("/other review it")],
        vec![(
            "(Other stopped; naming it again starts it anew)",
            vec![line("yes"), Event::InputClosed],
        )],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(
        drawn.ends_with(
            "(Other stopped; naming it again starts it anew)\n\
             (nothing was sent; still Fake)\nstill here\n"
        ),
        "{drawn}"
    );
    assert!(!record.contains(r#""approved""#), "{record}");
    assert!(!record.contains(r#""to":"other-acp""#), "{record}");
}

// The agent before, stopping once another is chosen, leaves the chat with the one chosen.
#[test]
fn the_agent_before_stopping_leaves_the_chat_with_the_one_chosen() {
    // It answers once and stops.
    let mut first = opening();
    first.extend([prompt("plan it"), chunk("a plan"), done(3, "end_turn")]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            "The developer, to Fake: plan it",
            r#""text":"carry on""#,
        ]),
        chunk("carrying"),
        done(3, "end_turn"),
        prompt("and then"),
        chunk("onward"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![line("plan it"), line("/other")],
        vec![(
            "(Fake stopped; naming it again starts it anew)",
            vec![
                line("carry on"),
                line("yes"),
                line("and then"),
                Event::InputClosed,
            ],
        )],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(!drawn.contains("could not be saved"), "{drawn}");
    assert!(
        counted(&drawn).ends_with(
            "? Send it to Other? yes sends it with your message; no sends nothing\n\
             (Other was sent N characters to catch it up)\ncarrying\nonward\n"
        ),
        "{drawn}"
    );
}

// An agent that stops while its model is changed is gone: naming it again starts it anew.
#[test]
fn an_agent_that_stops_while_its_model_is_changed_is_started_anew_when_named() {
    let mut first = opening();
    first.extend([
        prompt("still here"),
        chunk("yes"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let theirs = [("delta", "Delta"), ("gamma", "Gamma")];
    let mut second = opening_as("Other", offering("delta", &theirs));
    second.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"gamma""#,
        ]),
        Step::Exit(3),
    ]);
    let others = || {
        vec![other_offering(
            "other-acp",
            "Other",
            SignIn::SignedIn,
            &theirs,
        )]
    };
    let among = Among {
        seconds: vec![("other-acp", "Other", second)],
        others: &others,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![
            line("/gamma hi"),
            line("still here"),
            line("/other again"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(
        drawn.starts_with(
            "Fake 1.0\n(starting Other)\n(Other stopped; naming it again starts it anew)\n\
             (nothing was sent; still Fake)\nyes\n(starting Other)\n\
             Before your message, Other would be sent this to catch it up:\n"
        ),
        "{drawn}"
    );
}

// A message an agent cannot take is the agent's stopping, not the chat's output going unread.
#[test]
fn a_message_an_agent_cannot_take_is_an_error_of_the_agents() {
    let mut steps = opening();
    let opened = steps.pop().unwrap();
    // It reads no more, and only then says its session is open.
    steps.extend([shell("exec 0<&-"), opened]);
    let (held, drawn) = chat(steps, vec![line("go")], vec![]);
    let why = held.unwrap_err();
    assert_eq!(why.to_string(), "the agent stopped");
    assert!(why.downcast_ref::<std::io::Error>().is_none(), "{why:?}");
    assert_eq!(drawn, "Fake 1.0\n");
}

// An agent gone before the chat asks it anything stopped before it began, as
// one that goes before it answers.
#[test]
fn an_agent_gone_before_it_is_asked_anything_stopped_before_it_began() {
    let dir = scratch();
    let script = dir.join("agent");
    plant_agent(&script, &[Step::Exit(3)]);
    let (sender, events) = channel();
    let (gone, went) = channel();
    let mut agent = Agent::start(&script, &[], &dir, None, move |message: Incoming| {
        let closed = matches!(message, Incoming::Closed);
        let _ = sender.send(Event::Agent(0, message));
        if closed {
            let _ = gone.send(());
        }
    })
    .unwrap();
    // It has exited, and said so, before the chat writes to it. A child
    // another test is starting can hold its input open an instant longer.
    went.recv().unwrap();
    while agent.notify(acp::cancel("s1")).is_ok() {
        std::thread::yield_now();
    }
    let mut drawn = Vec::new();
    let held = run(
        agent,
        &events,
        &mut drawn,
        None,
        Place {
            cwd: &dir,
            first: "fake",
            agents: Vec::new(),
            others: &Vec::new,
            start: &|_, _| anyhow::bail!("no such agent here"),
            review: &|_, _, _| anyhow::bail!("no reviewer configured"),
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: None,
            record: None,
            files: None,
        },
    );
    assert_eq!(
        held.unwrap_err().to_string(),
        "the agent stopped before it began"
    );
    assert_eq!(drawn, b"");
}

// An agent in the chat is one agent to a line naming it, whatever it calls itself.
#[test]
fn an_agent_in_the_chat_is_named_again_whatever_it_calls_itself() {
    let mut first = opening();
    first.extend([
        prompt("plan it"),
        chunk("a plan"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect(r#""text":"review it""#),
        chunk("fine"),
        done(3, "end_turn"),
        prompt("again"),
        chunk("twice"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other-acp", "The Other One", second)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![
            line("plan it"),
            line("/other review it"),
            line("yes"),
            line("/other again"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(!drawn.contains("could be"), "{drawn}");
    assert!(drawn.ends_with("fine\ntwice\n"), "{drawn}");
}

// A review that is not the last thing an agent missed is still told with its outcome.
#[test]
fn an_earlier_review_is_told_with_its_outcome() {
    use telmoni::chat::reviews::Worker;
    let dir = scratch();
    let mut writer = opening();
    writer.extend([
        expect_all(&[
            r#""text":"what now""#,
            r"review #1 answered, beginning: Review question: check the retry\nfinished\nthe retry never stops\n",
            r"review #2 answered, in full:\nReview question: check the lock\nfinished\nthe lock leaks\n",
        ]),
        chunk("on it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("writer"), &writer);
    for (name, question, finding) in [
        ("one", "check the retry", "the retry never stops"),
        ("two", "check the lock", "the lock leaks"),
    ] {
        let mut review = opening();
        review.extend([
            prompt(question),
            chunk(finding),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        plant_agent(&dir.join(name), &review);
    }
    let (tx, rx) = channel();
    let writer = Agent::start(&dir.join("writer"), &[], &dir, None, {
        let tx = tx.clone();
        move |msg| {
            let _ = tx.send(Event::Agent(0, msg));
        }
    })
    .unwrap();
    let launch = |_: &str, number, question| {
        let cwd = dir.clone();
        let command = cwd.join(if number == 1 { "one" } else { "two" });
        Ok(Worker::start(
            number,
            question,
            tx.clone(),
            move |_, sink| Ok((Agent::start(&command, &[], &cwd, None, sink)?, cwd)),
        ))
    };
    let mut output = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [
            (
                "  | the retry never stops",
                vec![line("/ask reviewer check the lock")],
            ),
            (
                "  | the lock leaks",
                vec![line("what now"), Event::InputClosed],
            ),
        ]
        .into(),
    };
    let mut hints: Vec<u8> = Vec::new();
    let mut last = None;
    let mut approve = |question: Option<telmoni::chat::Question>| {
        if question != last
            && let Some((time, "yes or no? ")) = question
        {
            tx.send(Event::Edited("yes".into(), Some(time))).unwrap();
        }
        last = question;
    };
    tx.send(line("/ask reviewer check the retry")).unwrap();
    run(
        writer,
        &rx,
        &mut output,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut approve),
            names: None,
            board: None,
            settle: Duration::ZERO,
            colour: false,
        }),
        Place {
            cwd: &dir,
            first: "writer",
            agents: vec![("reviewer".into(), "Reviewer".into())],
            others: &Vec::new,
            start: &|_, _| anyhow::bail!("unexpected handoff"),
            review: &launch,
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: None,
            record: None,
            files: None,
        },
    )
    .unwrap();
    let output = String::from_utf8(output.text).unwrap();
    assert!(output.ends_with("on it\n"), "{output}");
    std::fs::remove_dir_all(dir).unwrap();
}

// A review that cannot start says the whole of why, not its last step alone.
#[test]
fn a_review_that_fails_says_the_whole_of_why() {
    use telmoni::chat::reviews::{Update, Worker};
    let (tx, rx) = channel();
    let _worker = Worker::start(1, "anything".into(), tx, |_, _| {
        Err(anyhow::anyhow!("Permission denied").context("copying a.txt for review"))
    });
    match rx.recv().unwrap() {
        Event::Review(1, Update::End(state)) => {
            assert_eq!(
                state,
                "failed (copying a.txt for review: Permission denied)"
            );
        }
        other => panic!("{other:?}"),
    }
}

// Lines typed during a turn go in order: one behind a line that needs a yes waits for it.
#[test]
fn a_line_typed_behind_one_that_needs_a_yes_waits_for_the_answer() {
    let dir = scratch();
    let mut writer = opening();
    writer.extend([
        prompt("go"),
        chunk("working"),
        expect(r#""method":"session/cancel""#),
        done(3, "cancelled"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("writer"), &writer);
    let mut other = opening_as("Other", serde_json::Value::Null);
    other.extend([
        expect(r#""text":"check it""#),
        chunk("checked"),
        done(3, "end_turn"),
        prompt("also this"),
        chunk("and that"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("other"), &other);
    let (tx, rx) = channel();
    let start = |id: &str, slot| {
        let tx = tx.clone();
        Agent::start(&dir.join(id), &[], &dir, None, move |msg| {
            let _ = tx.send(Event::Agent(slot, msg));
        })
    };
    let writer = start("writer", 0).unwrap();
    let typed = |text: &str| Event::Edited(text.to_owned(), None);
    let mut output = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [
            (
                "working",
                vec![typed("/other check it"), typed("also this")],
            ),
            // The chat ends here unless the second line was kept.
            ("checked", vec![Event::InputClosed]),
        ]
        .into(),
    };
    let mut hints = Drawn {
        text: Vec::new(),
        sender: tx.clone(),
        cues: [(
            "(held until this turn ends)\n(held until this turn ends)\n",
            vec![Event::Interrupt],
        )]
        .into(),
    };
    let mut last = None;
    let mut approve = |question: Option<telmoni::chat::Question>| {
        if question != last
            && let Some((time, "yes or no? ")) = question
        {
            tx.send(Event::Edited("yes".into(), Some(time))).unwrap();
        }
        last = question;
    };
    tx.send(typed("go")).unwrap();
    run(
        writer,
        &rx,
        &mut output,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut approve),
            names: None,
            board: None,
            settle: Duration::ZERO,
            colour: false,
        }),
        Place {
            cwd: &dir,
            first: "writer",
            agents: vec![("other".into(), "Other".into())],
            others: &Vec::new,
            start: &start,
            review: &|_, _, _| anyhow::bail!("no reviewer configured"),
            run: &|_| anyhow::bail!("no run here"),
            view: &|_, _, _| anyhow::bail!("no run here"),
            test: &|_| anyhow::bail!("no tests here"),
            runs: None,
            evaluations: None,
            memories: None,
            record: None,
            files: None,
        },
    )
    .unwrap();
    let output = String::from_utf8(output.text).unwrap();
    assert!(output.ends_with("checked\nand that\n"), "{output}");
    std::fs::remove_dir_all(dir).unwrap();
}

// A hand-over's question names the agent a no goes back to: the one that last had a turn.
#[test]
fn a_hand_over_question_names_the_agent_a_no_goes_back_to() {
    let mut first = opening();
    first.extend([
        prompt("plan it"),
        chunk("a plan"),
        done(3, "end_turn"),
        prompt("continue"),
        chunk("still here"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut middle = opening_as("Middle", serde_json::Value::Null);
    middle.push(Step::UntilInputCloses);
    let mut last = opening_as("Last", serde_json::Value::Null);
    last.push(Step::UntilInputCloses);
    let among = Among {
        seconds: vec![("middle", "Middle", middle), ("last", "Last", last)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, _, _) = chat_among(
        first,
        among,
        vec![
            line("plan it"),
            line("/middle"),
            line("/last try"),
            line("no"),
            line("continue"),
            Event::InputClosed,
        ],
        vec![],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert!(
        drawn.ends_with(
            "? Send it to Last? yes sends it with your message; no sends nothing, and Fake stays\n\
             (nothing was sent; still Fake)\nstill here\n"
        ),
        "{drawn}"
    );
}

// A terminal is told the names a line can start with: the chat's commands,
// each agent and each model with how it stands, a name two models share
// given behind its agent's, what is not ready dimmed, and the working
// agent's own commands under the chat's. Each reaches what `/model` reaches
// by it, and one that is not ready leaves the chat where it was.
#[test]
fn the_names_told_reach_what_the_model_list_reaches_by_them() {
    let held = |by: &str| {
        let mine = [("alpha", "Alpha"), ("shared", "Shared")];
        let mut first = opening_offering(offering("alpha", &mine));
        let opened = first.pop().unwrap();
        first.extend([
            update(
                "available_commands_update",
                json!({ "availableCommands": [
                    { "name": "summarize", "description": "Sum it\nup" },
                    { "name": "help", "description": "Its own help" },
                ] }),
            ),
            opened,
            expect_all(&[
                r#""method":"session/set_config_option""#,
                r#""value":"shared""#,
            ]),
            Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
                "result": { "configOptions": offering("shared", &mine) } })),
            Step::UntilInputCloses,
        ]);
        let theirs = [
            ("delta", "Delta"),
            ("shared", "Shared"),
            ("gamma", "Gamma 2"),
        ];
        let mut second = opening_as("Other", offering("delta", &theirs));
        second.extend([
            expect_all(&[
                r#""method":"session/set_config_option""#,
                r#""value":"gamma""#,
            ]),
            Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
                "result": { "configOptions": offering("gamma", &theirs) } })),
            Step::UntilInputCloses,
        ]);
        let others = || {
            vec![
                other_offering("other-acp", "Other", SignIn::SignedIn, &theirs),
                other_offering(
                    "locked",
                    "Locked",
                    SignIn::SignedOut,
                    &[("vault", "Vault 9"), ("cloak", "Clo\u{1b}[2Jak")],
                ),
            ]
        };
        let among = Among {
            seconds: vec![
                ("other-acp", "Other", second),
                ("locked", "Locked", vec![Step::Exit(1)]),
            ],
            others: &others,
            recorded: false,
        };
        let mut told: Vec<Vec<Name>> = Vec::new();
        let mut tell = |names: Vec<Name>| told.push(names);
        let (held, drawn, hints, _) = chat_telling(
            first,
            among,
            vec![
                line("/model"),
                line(&format!("{by}fake/shared")),
                line(&format!("{by}gamma-2")),
                line(&format!("{by}vault-9")),
                Event::InputClosed,
            ],
            vec![],
            Some(vec![]),
            (Duration::ZERO, false),
            Some(&mut tell),
        );
        held.unwrap();
        (drawn, hints, told)
    };
    let (drawn, hints, told) = held("/");
    assert_eq!(
        drawn,
        "Fake 1.0\n(model: Shared)\n\
         (now Other · Gamma 2; what it missed goes with your next message)\n"
    );
    assert!(
        hints.ends_with(
            "(starting Other)\n(Sign in to Locked to use these, with the agent's own program; \
             nothing was sent)\n"
        ),
        "{hints}"
    );
    assert_eq!((drawn, hints), {
        let (drawn, hints, _) = held("/model ");
        (drawn, hints)
    });
    // A row as a list would give it, one that is dimmed marked.
    let rows = |names: &[Name]| -> Vec<String> {
        let row = |name: &Name| {
            format!(
                "{}{}: {}",
                ["", "~"][usize::from(name.dim)],
                name.name,
                name.about
            )
        };
        names.iter().skip(COMMANDS.len()).map(row).collect()
    };
    let asked = |names: &&Vec<Name>| names.iter().any(|name| name.name == "vault-9");
    let once_asked = told.iter().find(asked).unwrap();
    let commands: Vec<&str> = once_asked.iter().map(|name| name.name.as_str()).collect();
    assert_eq!(commands[..COMMANDS.len()], COMMANDS);
    assert_eq!(
        rows(once_asked),
        [
            "fake: Fake · Alpha · working now",
            "other: Other · ready",
            "~locked: Locked · signed out",
            "alpha: Fake · Alpha · working now",
            "fake/shared: Fake · Shared",
            "delta: Other · Delta · ready",
            "other/shared: Other · Shared · ready",
            "gamma-2: Other · Gamma 2 · ready",
            "~vault-9: Locked · Vault 9 · signed out",
            "~cloak: Locked · Clo[2Jak · signed out",
            "summarize: Fake · Sum it up",
        ]
    );
    // The names follow the chat: the other agent works now, with no command of its own.
    assert_eq!(
        rows(told.last().unwrap()),
        [
            "fake: Fake · Shared · in this chat",
            "other: Other · Gamma 2 · working now",
            "~locked: Locked · signed out",
            "alpha: Fake · Alpha",
            "fake/shared: Fake · Shared · in this chat",
            "delta: Other · Delta",
            "other/shared: Other · Shared",
            "gamma-2: Other · Gamma 2 · working now",
            "~vault-9: Locked · Vault 9 · signed out",
            "~cloak: Locked · Clo[2Jak · signed out",
        ]
    );
    // A name that could not be drawn as it is gives way to the model's id.
    let drawn_whole = |name: &Name| !(name.name.clone() + &name.about).contains(char::is_control);
    assert!(told.iter().flatten().all(drawn_whole));
}

/// The chat's own commands, as a list of names begins.
const COMMANDS: [&str; 24] = [
    "model", "mode", "ask", "check", "run", "eval", "runs", "board", "stop", "diff", "keep",
    "discard", "brief", "handoff", "retry", "remember", "memory", "changes", "undo", "redo",
    "usage", "help", "quit", "exit",
];

// Each command a terminal is told is the chat's own, taken as one: told
// before the first agent has started, and with that agent's name after. The
// two that end the chat come last.
#[test]
fn the_commands_told_are_ones_the_chat_takes() {
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let among = Among {
        seconds: Vec::new(),
        others: &Vec::new,
        recorded: false,
    };
    let mut told: Vec<Vec<Name>> = Vec::new();
    let mut tell = |names: Vec<Name>| told.push(names);
    let mut typed: Vec<Event> = COMMANDS
        .iter()
        .map(|command| line(&format!("/{command}")))
        .collect();
    typed.push(Event::InputClosed);
    let (held, drawn, hints, _) = chat_telling(
        steps,
        among,
        typed,
        vec![],
        Some(vec![]),
        (Duration::ZERO, false),
        Some(&mut tell),
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\n");
    assert!(!hints.contains("no agent or model"), "{hints}");
    let names =
        |told: &Vec<Name>| -> Vec<String> { told.iter().map(|name| name.name.clone()).collect() };
    assert_eq!(names(&told[0]), COMMANDS);
    assert_eq!(names(&told[1]), [&COMMANDS[..], &["fake"]].concat());
    assert!(told[1..].iter().all(|names| names == &told[1]));
}

// What an agent says while it answers is drawn without the names being told
// again, and what it then says of its commands is told.
#[test]
fn the_names_are_told_again_for_what_may_change_them_not_for_what_is_drawn() {
    let mut steps = opening();
    steps.push(prompt("hello"));
    steps.extend((0..30).map(|_| chunk("w")));
    steps.extend([
        update(
            "available_commands_update",
            json!({ "availableCommands": [
                { "name": "summarize", "description": "Sum it up" },
            ] }),
        ),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: Vec::new(),
        others: &Vec::new,
        recorded: false,
    };
    let mut told: Vec<Vec<Name>> = Vec::new();
    let mut tell = |names: Vec<Name>| told.push(names);
    let (held, drawn, _, _) = chat_telling(
        steps,
        among,
        vec![line("hello"), Event::InputClosed],
        vec![],
        Some(vec![]),
        (Duration::ZERO, false),
        Some(&mut tell),
    );
    held.unwrap();
    assert_eq!(drawn, format!("Fake 1.0\n{}\n", "w".repeat(30)));
    assert!(told.len() < 30, "told {} times", told.len());
    let last = told.last().unwrap().last().unwrap();
    assert_eq!(
        (last.name.as_str(), last.about.as_str()),
        ("summarize", "Fake · Sum it up")
    );
}
