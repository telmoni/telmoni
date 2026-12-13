//! What the agents said they used.

use super::*;

fn plan_limit(used: u64, size: u64) -> Step {
    // Leave half an hour either side so the displayed hour stays stable.
    let resets = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 50 * 3600
        + 1800;
    update(
        "usage_update",
        json!({ "used": used, "size": size, "_meta": { "_claude/rateLimit": {
            "status": "allowed", "rateLimitType": "seven_day",
            "unifiedWindows": { "seven_day": { "utilization": 0.11, "resetsAt": resets } },
        } } }),
    )
}

// Turn usage follows an answer only at a terminal.
#[test]
fn a_turn_is_followed_by_what_the_agent_says_it_used() {
    let steps = || {
        let mut steps = opening();
        steps.extend([
            prompt("one"),
            chunk("first"),
            ended_using(
                3,
                "end_turn",
                json!({ "totalTokens": 17202, "inputTokens": 3501, "outputTokens": 5,
                    "cachedReadTokens": 13696, "cachedWriteTokens": 0 }),
            ),
            prompt("two"),
            plan_limit(5, 10),
            chunk("second"),
            ended_using(
                4,
                "end_turn",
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

// `/usage` says what each agent said it used in the chat, how full its
// context is, and its plan's limit with when that was said. A turn that
// said nothing is named as not counted; before any has ended, that is said.
#[test]
fn usage_is_what_each_agent_said_and_names_what_none_said() {
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        plan_limit(45200, 200_000),
        chunk("first"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 17202, "inputTokens": 3501, "outputTokens": 5,
                "cachedReadTokens": 13696, "cachedWriteTokens": 0 }),
        ),
        prompt("two"),
        chunk("second"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/usage"),
            line("one"),
            line("two"),
            line(" /usage "),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n(no agent has said anything of its use in this chat yet)\nfirst\nsecond\n\
         Fake: 17.2k tokens in 1 turn: 3.5k in, 5 out, 13.7k cached\n\
         \x20   not counted: 1 turn that said nothing\n\
         \x20   context: 45.2k of 200.0k tokens\n\
         \x20   plan: 11% of the seven day limit, resets in 2d 2h, said just now\n\
         In all: 17.2k tokens, not counting what was not said\n"
    );
}

// A recorded chat counts its agents' use as the chat's. Reopened, it counts
// what they say from then on, and says that it does: what they used before
// is not kept.
#[test]
fn use_in_a_reopened_chat_is_said_to_be_counted_from_there() {
    let fresh = "(no agent has said anything of its use in this chat yet)\n\
         (7 tokens: 5 in, 2 out · 7 this chat)\n\
         Fake: 7 tokens in 1 turn: 5 in, 2 out\n\
         In all: 7 tokens\n";
    let again = "(no agent has said anything of its use since this chat was reopened)\n\
         (7 tokens: 5 in, 2 out · 7 since reopened)\n\
         Fake: 7 tokens in 1 turn: 5 in, 2 out\n\
         In all: 7 tokens\n\
         Counted since this chat was reopened: what was used before is not kept.\n";
    for (reopened, shown) in [(false, fresh), (true, again)] {
        let dir = scratch();
        let record = dir.join("chat.jsonl");
        if reopened {
            std::fs::write(&record, "{\"chat\":1,\"cwd\":\"/\",\"started\":1}\n").unwrap();
        }
        let mut steps = opening();
        steps.extend([
            prompt("one"),
            chunk("a"),
            ended_using(
                3,
                "end_turn",
                json!({ "totalTokens": 7, "inputTokens": 5, "outputTokens": 2 }),
            ),
            Step::UntilInputCloses,
        ]);
        plant_agent(&dir.join("agent"), &steps);
        let (tx, rx) = channel();
        let from_agent = tx.clone();
        let agent = Agent::start(&dir.join("agent"), &[], &dir, None, move |message| {
            let _ = from_agent.send(Event::Agent(0, message));
        })
        .unwrap();
        for typed in ["/usage", "one", "/usage", "/quit"] {
            tx.send(line(typed)).unwrap();
        }
        let (mut drawn, mut hints) = (Vec::new(), Vec::new());
        run(
            agent,
            &rx,
            &mut drawn,
            Some(Terminal {
                hint: &mut hints,
                prompt: None,
                names: None,
                board: None,
                settle: Duration::ZERO,
                colour: false,
            }),
            Place {
                cwd: &dir,
                first: "fake",
                agents: Vec::new(),
                others: &Vec::new,
                start: &|_, _| anyhow::bail!("no other agent here"),
                review: &|_, _, _| anyhow::bail!("no reviewer here"),
                run: &|_| anyhow::bail!("no run here"),
                view: &|_, _, _| anyhow::bail!("no run here"),
                test: &|_| anyhow::bail!("no tests here"),
                runs: None,
                evaluations: None,
                memories: None,
                record: Some(record),
                files: None,
            },
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(String::from_utf8(drawn).unwrap(), "Fake 1.0\na\n");
        assert_eq!(
            String::from_utf8(hints).unwrap(),
            shown,
            "reopened: {reopened}"
        );
    }
}

// Each agent's use is its own: a plan's limit one agent said is not put to
// another's turn, an agent that said nothing of any turn is named as not
// counted, and the chat's total is every agent's.
#[test]
fn usage_is_kept_by_agent() {
    let mut first = opening();
    first.extend([
        prompt("one"),
        update(
            "usage_update",
            json!({ "used": 5, "size": 10, "_meta": { "_claude/rateLimit": {
                "rateLimitType": "five_hour",
                "unifiedWindows": { "five_hour": { "utilization": 0.5 } },
            } } }),
        ),
        chunk("a"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 100, "inputTokens": 60, "outputTokens": 40 }),
        ),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect(r#""text":"two""#),
        chunk("b"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 10, "inputTokens": 6, "outputTokens": 4 }),
        ),
        Step::UntilInputCloses,
    ]);
    let mut third = opening_as("Quiet", serde_json::Value::Null);
    third.extend([
        expect(r#""text":"three""#),
        chunk("c"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let among = Among {
        seconds: vec![("other-acp", "Other", second), ("quiet", "Quiet", third)],
        others: &Vec::new,
        recorded: false,
    };
    let (held, drawn, hints, _) = chat_among(
        first,
        among,
        vec![
            line("one"),
            line("/other two"),
            line("yes"),
            line("/quiet three"),
            line("yes"),
            line("/usage"),
            Event::InputClosed,
        ],
        vec![],
        Some(vec![]),
        (Duration::ZERO, false),
    );
    held.unwrap();
    assert_eq!(
        counted(&drawn),
        "Fake 1.0\na\n(now Other; sent N characters to catch it up)\nb\n\
         (now Quiet; sent N characters to catch it up)\nc\n"
    );
    for line in [
        "(100 tokens: 60 in, 40 out · 100 this chat · plan: 50% of the five hour limit)\n",
        "(10 tokens: 6 in, 4 out · 110 this chat)\n",
    ] {
        assert!(hints.contains(line), "{hints}");
    }
    assert!(
        hints.ends_with(
            "Fake: 100 tokens in 1 turn: 60 in, 40 out\n\
             \x20   context: 5 of 10 tokens\n\
             \x20   plan: 50% of the five hour limit, said just now\n\
             Other: 10 tokens in 1 turn: 6 in, 4 out\n\
             Quiet: not counted: 1 turn that said nothing\n\
             In all: 110 tokens, not counting what was not said\n"
        ),
        "{hints}"
    );
}

// What a review said it used is counted apart from the writer's turns, by
// its reviewer; one that ends without saying is named as not counted.
#[test]
fn usage_counts_a_review_apart_from_the_writers_turns() {
    let reviewer = |end: Step| {
        let mut steps = reviewing("check it");
        steps.extend([chunk("a finding"), end, Step::UntilInputCloses]);
        steps
    };
    let asking = |end: Step| {
        chat_with_a_reviewer(
            reviewer(end),
            vec![line("/ask reviewer check it")],
            [
                vec![(
                    "review #1 · finished]",
                    vec![line("/usage"), line("/quit"), read_on()],
                )],
                vec![],
            ],
            &mut |asked| yes_then(asked, ""),
            None,
        )
    };
    let used = json!({ "totalTokens": 50, "inputTokens": 30, "outputTokens": 20 });
    let (held, _, hints) = asking(ended_using(3, "end_turn", used));
    held.unwrap();
    assert!(
        hints.ends_with(
            "reviewer, reviewing: 50 tokens in 1 review: 30 in, 20 out\nIn all: 50 tokens\n"
        ),
        "{hints}"
    );
    let (held, _, hints) = asking(done(3, "end_turn"));
    held.unwrap();
    assert!(
        hints.ends_with("reviewer, reviewing: not counted: 1 review that said nothing\n"),
        "{hints}"
    );
    // One that never reached a model has used nothing to count.
    let (held, drawn, hints) = chat_with_a_reviewer(
        vec![Step::Exit(1)],
        vec![line("/ask reviewer check it")],
        [
            vec![(
                "review #1 · failed",
                vec![line("/usage"), line("/quit"), read_on()],
            )],
            vec![],
        ],
        &mut |asked| yes_then(asked, ""),
        None,
    );
    held.unwrap();
    assert!(drawn.contains("review #1 · failed (reviewer"), "{drawn}");
    assert!(
        hints.ends_with("(no agent has said anything of its use in this chat yet)\n"),
        "{hints}"
    );
}
