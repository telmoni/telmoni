//! Memories saved for a folder.

use super::*;

/// How the block of a folder's memories begins.
const MEMORIES: &str = "Memories the developer saved for this folder with Telmoni, newest first. \
    Each holds for every agent working here:";

/// The block of the memories `facts`, newest first, each with its number.
fn memories_block(facts: &[(usize, &str)]) -> String {
    let mut block = MEMORIES.to_owned();
    for (number, fact) in facts {
        block.push_str(&format!("\n#{number}: {fact}"));
    }
    block
}

/// The rows of the memories kept beside `checkout`, without their times.
fn memories_in(checkout: &Checkout) -> Vec<serde_json::Value> {
    let path = checkout.0.join("memories.jsonl");
    lines_of_record(&std::fs::read_to_string(path).unwrap_or_default())
}

/// Saves memory `number` for `checkout`'s folder as another chat would,
/// while this one waits: its line as the record keeps it.
fn saved_elsewhere(checkout: &Checkout, number: usize) {
    let row = json!({ "memory": number, "cwd": checkout.work(), "fact": "saved elsewhere",
        "by": "developer" });
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(checkout.0.join("memories.jsonl"))
        .unwrap();
    writeln!(file, "{row}").unwrap();
}

/// Saves `facts` for `checkout`'s folder in a chat of their own, which is
/// not recorded.
fn remembered(checkout: &Checkout, facts: &[&str]) {
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut typed: Vec<Event> = facts
        .iter()
        .map(|fact| line(&format!("/remember {fact}")))
        .collect();
    typed.push(Event::InputClosed);
    let (held, _, hints, _) = chat_running(
        checkout,
        writer,
        typed,
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: Vec::new(),
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: false,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let saved = "(each agent here is told it with its next message, and each session that \
                 starts here opens with it)\n";
    assert_eq!(hints, saved.repeat(facts.len()));
}

// A memory saved before a session opens is in the block it opens with,
// once, and is not told to it again; one saved after is told to it with its
// next message. The chat reopened says what each session was given, and the
// next chat in the folder opens its first session with them.
#[test]
fn a_memory_is_told_at_once_and_opens_each_new_session_in_its_folder() {
    let checkout = Checkout::new();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = opening();
    writer.extend([
        keeping(&got("first")),
        chunk("FIRST ANSWER"),
        done(3, "end_turn"),
        keeping(&got("second")),
        chunk("SECOND ANSWER"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let fact = "Tests run with make check, never with cargo test alone";
    let later = "Never edit vendor/";
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        // Saved on one line, whatever space it was typed with.
        vec![
            line("/remember  Tests run with make  check,\tnever with cargo test alone "),
            line("/brief"),
            line("hello"),
        ],
        Running {
            runs: Vec::new(),
            models: &[],
            // Once the turn has ended, so that nothing typed is held behind it.
            drawn: vec![
                then("FIRST ANSWER\n", || {
                    vec![
                        line("/remember Never edit vendor/"),
                        line("/memory"),
                        line("again"),
                    ]
                }),
                then("SECOND ANSWER", || vec![Event::InputClosed]),
            ],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let block = memories_block(&[(1, fact)]);
    let told = format!("The developer saved memory #1 for this folder: {fact}");
    let told_later = format!("The developer saved memory #2 for this folder: {later}");
    // Saved before the session opened: in its block, with nothing to catch up on.
    assert_eq!(kept(&got("first")), [block.as_str(), "hello"]);
    // Saved after: told with the next message, which no block opens.
    let second = kept(&got("second"));
    assert_eq!(second.len(), 2, "{second:?}");
    assert!(
        second[0].contains(&format!("\n- {told_later}\n")),
        "{}",
        second[0]
    );
    assert!(!second[0].contains("memory #1"), "{}", second[0]);
    assert!(!second[0].contains(MEMORIES), "{}", second[0]);
    assert_eq!(second[1], "again");
    // The first agent is sent what it missed without a yes: what went first is said.
    let notes = format!(
        "Fake 1.0\n\
         ({told})\n\
         (this folder's memories #1 went first: /memory shows them)\n\
         FIRST ANSWER\n\
         ({told_later})\n\
         (Fake was sent "
    );
    assert!(drawn.starts_with(&notes), "{drawn}");
    assert!(
        drawn.ends_with(" characters to catch it up)\nSECOND ANSWER\n"),
        "{drawn}"
    );
    let saved = "(each agent here is told it with its next message, and each session that starts \
                 here opens with it)\n";
    let listed = format!(
        "Memories saved for this folder, newest first:\n\
         \x20 #2  {later}\n\
         \x20 #1  {fact}\n\
         Given in this chat, as each session opened:\n\
         \x20 Fake: #1\n\
         (/remember <fact> saves one; /memory retire <number> stops it being given)\n"
    );
    assert_eq!(
        hints,
        format!("{saved}(Fake has missed nothing)\n{saved}{listed}")
    );
    let rows = lines_of_record(&record);
    assert!(
        rows.contains(&json!({ "remembered": 1, "told": told })),
        "{record}"
    );
    assert!(
        rows.contains(&json!({ "remembered": 2, "told": told_later })),
        "{record}"
    );
    assert!(
        rows.contains(&json!({ "given": "Fake", "memories": [1], "text": block })),
        "{record}"
    );
    let work = checkout.work().to_string_lossy().into_owned();
    assert_eq!(
        memories_in(&checkout),
        [
            json!({ "memory": 1, "cwd": work, "fact": fact, "by": "developer", "chat": "one" }),
            json!({ "memory": 2, "cwd": work, "fact": later, "by": "developer", "chat": "one" }),
        ]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let file = std::fs::metadata(checkout.0.join("memories.jsonl")).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }

    // The chat reopened says what each of its sessions was given. Its new
    // session opens with the memories as they stand, shown with what it
    // missed, which does not tell it again of their saving.
    let mut writer = opening();
    writer.extend([
        keeping(&got("resumed")),
        chunk("RESUMED ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, redrawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/memory"), line("resumed")],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: vec![then("RESUMED ANSWER", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let both = memories_block(&[(2, later), (1, fact)]);
    let resumed = kept(&got("resumed"));
    assert_eq!(resumed.len(), 3, "{resumed:?}");
    assert_eq!(resumed[0], both);
    assert!(
        resumed[1].contains("\n- The developer, to Fake: again\n"),
        "{}",
        resumed[1]
    );
    assert!(!resumed[1].contains("saved memory"), "{}", resumed[1]);
    assert_eq!(resumed[2], "resumed");
    for line in [&told, &told_later] {
        assert!(redrawn.contains(&format!("\n({line})\n")), "{redrawn}");
    }
    assert_eq!(
        hints,
        format!(
            "(last handoff from fake to fake: the receiving agent answered; the message will \
             not be repeated)\n\
             {listed}\
             Fake would first be given the memories saved for this folder:\n\
             {}\
             Before your message, Fake would be sent this to catch it up:\n\
             {}\
             ? Send it to Fake? yes sends it with your message; no sends nothing\n",
            quoted(&both),
            quoted(&resumed[1]),
        )
    );

    // The next chat here opens its first session with them, and says so.
    let mut writer = opening();
    writer.extend([
        keeping(&got("next")),
        chunk("NEXT ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, _, _) = chat_running(
        &checkout,
        writer,
        vec![line("next")],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: vec![then("NEXT ANSWER", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: false,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(kept(&got("next")), [both.as_str(), "next"]);
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (this folder's memories #2 and #1 went first: /memory shows them)\n\
         NEXT ANSWER\n"
    );
}

// What should not be kept is refused, saying why, and what looks like a
// secret is never shown again; nothing is saved, and /memory says so.
// Without the CLI's configuration directory there is nowhere to keep one.
#[test]
fn remember_refuses_what_it_should_not_keep_and_says_why() {
    let checkout = Checkout::new();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let key = "sk-ant-api03-abcdefghijklmnop";
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![
            line("/remember"),
            line(&format!("/remember {}", "x".repeat(501))),
            line(&format!("/remember deploy with {key}")),
            line("/remember the DB password: hunter22"),
            line("/memory"),
            line("/memory retire 1"),
            line("/memory retire one"),
            line("/memory forget 1"),
            line(&format!("/remember {}", "y".repeat(500))),
            Event::InputClosed,
        ],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: Vec::new(),
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: false,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let usage = "Usage: /memory shows this folder's memories and what this chat's sessions were \
                 given; /memory retire <number> stops one being given\n";
    assert_eq!(
        hints,
        format!(
            "Usage: /remember <fact>: saved for this folder, and given to each agent that works \
             here\n\
             (not remembered: a memory holds at most 500 characters, and this has 501)\n\
             (not remembered: it looks as if it holds an API key or a token, by how it begins, \
             and a memory goes to every agent here)\n\
             (not remembered: it looks as if it holds a password or a key set to a value, and a \
             memory goes to every agent here)\n\
             No memories saved for this folder: /remember <fact> saves one, and each session \
             that starts here opens with it\n\
             (this folder holds no memory #1: /memory lists them)\n\
             {usage}{usage}\
             (each agent here is told it with its next message, and each session that starts \
             here opens with it)\n"
        )
    );
    let all = format!("{drawn}{hints}");
    assert!(!all.contains(key) && !all.contains("hunter22"), "{all}");
    // As long as a memory may be, it is kept; nothing refused was.
    let rows = memories_in(&checkout);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["fact"], "y".repeat(500));

    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_in(
        &Checkout::new(),
        steps,
        vec![
            typing("> ", "/remember a fact"),
            typing("> ", "/memory"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let nowhere = "(memories need the CLI's configuration directory, where they are kept)\n";
    assert_eq!(hints, format!("> {nowhere}> {nowhere}> "));
}

// A memory retired before a session opens is left out of the block it
// opens with, and is not told to it; one retired after is told to it with
// its next message. /memory lists it as retired.
#[test]
fn a_retired_memory_is_told_and_no_new_session_is_given_it() {
    let checkout = Checkout::new();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = opening();
    writer.extend([
        keeping(&got("first")),
        chunk("RETIRED ANSWER"),
        done(3, "end_turn"),
        keeping(&got("second")),
        chunk("TOLD ANSWER"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![
            line("/remember first fact"),
            line("/remember second fact"),
            line("/memory retire 1"),
            line("/memory retire #1"),
            line("/memory retire 7"),
            line("/memory"),
            line("go"),
        ],
        Running {
            runs: Vec::new(),
            models: &[],
            // Once the turn has ended, so that nothing typed is held behind it.
            drawn: vec![
                then("RETIRED ANSWER\n", || {
                    vec![line("/memory retire 2"), line("again")]
                }),
                then("TOLD ANSWER", || vec![Event::InputClosed]),
            ],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        kept(&got("first")),
        [memories_block(&[(2, "second fact")]).as_str(), "go"]
    );
    let retired = "The developer retired memory #1, which no longer holds: first fact";
    let retired_later = "The developer retired memory #2, which no longer holds: second fact";
    let second = kept(&got("second"));
    assert_eq!(second.len(), 2, "{second:?}");
    assert!(
        second[0].contains(&format!("\n- {retired_later}\n")),
        "{}",
        second[0]
    );
    assert!(!second[0].contains("memory #1"), "{}", second[0]);
    assert_eq!(second[1], "again");
    let notes = format!(
        "Fake 1.0\n\
         (The developer saved memory #1 for this folder: first fact)\n\
         (The developer saved memory #2 for this folder: second fact)\n\
         ({retired})\n\
         (this folder's memories #2 went first: /memory shows them)\n\
         RETIRED ANSWER\n\
         ({retired_later})\n\
         (Fake was sent "
    );
    assert!(drawn.starts_with(&notes), "{drawn}");
    assert!(
        drawn.ends_with(" characters to catch it up)\nTOLD ANSWER\n"),
        "{drawn}"
    );
    let saved = "(each agent here is told it with its next message, and each session that starts \
                 here opens with it)\n";
    let retiring = "(each agent here is told with its next message, and no session that starts \
                    here is given it)\n";
    assert_eq!(
        hints,
        format!(
            "{saved}{saved}{retiring}\
             (memory #1 was retired already)\n\
             (this folder holds no memory #7: /memory lists them)\n\
             Memories saved for this folder, newest first:\n\
             \x20 #2  second fact\n\
             Retired: #1\n\
             Given in this chat: none yet\n\
             (/remember <fact> saves one; /memory retire <number> stops it being given)\n\
             {retiring}"
        )
    );
    let rows = lines_of_record(&record);
    assert!(
        rows.contains(&json!({ "retired": 1, "told": retired })),
        "{record}"
    );
    assert!(
        rows.contains(&json!({ "retired": 2, "told": retired_later })),
        "{record}"
    );
    let work = checkout.work().to_string_lossy().into_owned();
    assert_eq!(
        memories_in(&checkout),
        [
            json!({ "memory": 1, "cwd": work, "fact": "first fact", "by": "developer",
                "chat": "one" }),
            json!({ "memory": 2, "cwd": work, "fact": "second fact", "by": "developer",
                "chat": "one" }),
            json!({ "memory": 1, "cwd": work, "retired": true }),
            json!({ "memory": 2, "cwd": work, "retired": true }),
        ]
    );
}

// A review's question opens with the folder's memories, shown before the
// person says yes; the reviewer receives them before the question.
#[test]
fn a_review_opens_with_the_folders_memories() {
    let block = memories_block(&[(1, "Reviews read the tests first")]);
    let mut reviewer = opening_offering(offering("small", &[("small", "Small")]));
    reviewer.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!(r#""text":"{}\n\ncheck it""#, block.replace('\n', r"\n")),
        ]),
        chunk("a finding"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints) = chat_with_a_reviewer(
        reviewer,
        vec![
            line("/remember Reviews read the tests first"),
            line("/ask reviewer check it"),
        ],
        [
            // Any ending, so that a question sent wrong fails at once.
            vec![("· review #1 · ", vec![line("/memory"), Event::InputClosed])],
            Vec::new(),
        ],
        &mut |asked| yes_then(asked, "s"),
        None,
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (The developer saved memory #1 for this folder: Reviews read the tests first)\n\
         [reviewer · Small · review #1 · finished]\n\
         \x20 | a finding\n"
    );
    assert!(
        hints.contains(&format!(
            "Question:\n\
             \x20 | check it\n\
             The reviewer would first be given the memories saved for this folder:\n{}\
             Start this review?\n",
            quoted(&block)
        )),
        "{hints}"
    );
    assert!(
        hints.ends_with(
            "Given in this chat, as each session opened:\n\
             \x20 review #1 · reviewer: #1\n\
             (/remember <fact> saves one; /memory retire <number> stops it being given)\n"
        ),
        "{hints}"
    );
}

// A run's task, and each of an evaluation's, opens with the folder's
// memories, shown before the person says yes: every run of an evaluation is
// given the same.
#[test]
fn runs_open_with_the_folders_memories() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let got = |name: &str| checkout.0.join(name);
    remembered(&checkout, &["Tests run with make check"]);
    let block = memories_block(&[(1, "Tests run with make check")]);
    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        keeping(&got("run")),
        chunk("RUN ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = add a line")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![then("(run #1 changed no file in its copy)\n", || {
                vec![line("/memory"), Event::InputClosed]
            })],
            // One saved once the person has been shown the run waits for the next session.
            beside: vec![then("Start this run?\n", || {
                saved_elsewhere(&checkout, 2);
                Vec::new()
            })],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(kept(&got("run")), [format!("{block}\n\nadd a line")]);
    assert!(
        hints.contains(&format!(
            "Task:\n\
             \x20 | add a line\n\
             Runner would first be given the memories saved for this folder:\n{}\
             Start this run?\n",
            quoted(&block)
        )),
        "{hints}"
    );
    assert!(
        hints.ends_with(
            "Memories saved for this folder, newest first:\n\
             \x20 #2  saved elsewhere\n\
             \x20 #1  Tests run with make check\n\
             Given in this chat, as each session opened:\n\
             \x20 run #1 · Runner: #1\n\
             (/remember <fact> saves one; /memory retire <number> stops it being given)\n"
        ),
        "{hints}"
    );

    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let got = |name: &str| checkout.0.join(name);
    remembered(&checkout, &["Tests run with make check"]);
    let mut small = opening_as("Runner", offering("small", &MODELS));
    small.extend([
        keeping(&got("small")),
        chunk("made it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut large = opening_as("Runner", offering("small", &MODELS));
    large.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"large""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("large", &MODELS) } })),
        keeping(&got("large")),
        chunk("left it"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval small,large = make it")],
        Running {
            runs: vec![small, large],
            models: &MODELS,
            drawn: vec![then("deletes its copy)\n", || vec![Event::InputClosed])],
            beside: vec![then("Start this evaluation?\n", || {
                saved_elsewhere(&checkout, 2);
                Vec::new()
            })],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    // Every run is given what the person was shown, the same for each.
    let task = format!("{block}\n\nmake it");
    assert_eq!(kept(&got("small")), [task.as_str()]);
    assert_eq!(kept(&got("large")), [task.as_str()]);
    assert!(
        hints.contains(&format!(
            "Tests: none: .telmoni/settings.json names no test command, so the runs are compared \
             without them\n\
             Each run would first be given the memories saved for this folder:\n{}\
             Start this evaluation?\n",
            quoted(&block)
        )),
        "{hints}"
    );
}

// A check in a chat sends its checker the folder's memories before its
// brief, as the person was shown, and each look's session opens with them,
// one saved in the chat among them and not told again in what was said;
// the working agent, told what was found, is not given them again.
#[test]
fn a_checks_looks_open_with_the_folders_memories() {
    let checkout = says_one();
    remembered(&checkout, &["a.txt holds one word"]);
    let block = memories_block(&[
        (2, "Fixes keep a.txt one line"),
        (1, "a.txt holds one word"),
    ]);
    let got = |name: &str| checkout.0.join(name);
    let mut writer = opening();
    writer.extend([
        keeping(&got("asked")),
        shell("printf 'two\\n' >a.txt"),
        chunk("It says two now."),
        done(3, "end_turn"),
        keeping(&got("fix")),
        shell("printf 'three\\n' >a.txt"),
        chunk("Right.\nFIXED 1: a.txt says three now\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line("/remember Fixes keep a.txt one line"), line(ASKED)],
        Checking {
            looks: vec![
                look(&got("first"), FOUND),
                look(&got("second"), "SETTLED 1: it says three\nCHECK: settled\n"),
            ],
            drawn: vec![then("each as settled)\n", || vec![Event::InputClosed])],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(kept(&got("asked")), [block.as_str(), ASKED]);
    assert_eq!(kept(&got("fix")), [TO_FIX]);
    let first = kept(&got("first"));
    assert_eq!(first.len(), 1);
    assert!(
        first[0].starts_with(&format!("{block}\n\n{CHECK_HEAD}")),
        "{}",
        first[0]
    );
    assert!(
        first[0].contains("\n- The developer, to Fake: "),
        "{}",
        first[0]
    );
    assert!(!first[0].contains("saved memory"), "{}", first[0]);
    // What the checker was sent is what the person was shown.
    let shown = hints
        .split_once("It is sent what follows, and no more of the chat:\n")
        .unwrap()
        .1
        .split_once("? Start this check?")
        .unwrap()
        .0;
    assert_eq!(shown, quoted(&first[0]));
    let second = kept(&got("second"));
    assert_eq!(second.len(), 1);
    assert!(
        second[0].starts_with(&format!("{block}\n\n{AGAIN_HEAD}")),
        "{}",
        second[0]
    );
}

// Outside a chat, a check's checker is sent the folder's memories before
// its brief, and what it is sent is what the person was shown.
#[test]
fn a_check_outside_a_chat_opens_with_the_folders_memories() {
    let checkout = says_two_uncommitted();
    remembered(&checkout, &["new.txt is read by nothing yet"]);
    let block = memories_block(&[(1, "new.txt is read by nothing yet")]);
    let sent = checkout.0.join("sent");
    let (ended, _, hints, started) = check_outside(
        &checkout,
        Outside::answering(look(&sent, "All of it holds.\nCHECK: none\n"), "yes"),
    );
    assert_eq!(ended.unwrap(), check::Outcome::Clean);
    assert_eq!(started, 1);
    let kept = kept(&sent);
    assert_eq!(kept.len(), 1);
    assert!(
        kept[0].starts_with(&format!("{block}\n\n{OUTSIDE_HEAD}")),
        "{}",
        kept[0]
    );
    assert_eq!(
        hints,
        format!(
            "{}(check · checker · starting)\n(check · checker · Small · working)\n",
            preview_outside(&kept[0])
        )
    );
}

// A new session that is sent what it missed only on a yes is shown the
// folder's memories with it, and is given them first, as shown: a memory
// saved before it joined is in them, and not told again in what it missed.
#[test]
fn a_hand_over_shows_the_memories_a_new_session_opens_with() {
    let block = memories_block(&[(1, "Other reviews, never writes")]);
    let escaped = block.replace('\n', r"\n");
    let mut first = opening();
    first.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!(r#""text":"{escaped}""#),
            r#""text":"hello""#,
        ]),
        chunk("FAKE ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Other", serde_json::Value::Null);
    second.extend([
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!(r#""text":"{escaped}""#),
            r#""text":"review it""#,
        ]),
        // The memories go first, then what it missed, then the message.
        shell(&format!(
            r#"case "$line" in *'"text":"{escaped}"'*'(From Telmoni'*'"text":"review it"'*) ;; *) exit 12;; esac"#
        )),
        shell(r#"case "$line" in *'saved memory'*) exit 13;; esac"#),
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
        vec![line("/remember Other reviews, never writes"), line("hello")],
        // Once the turn has ended, so that nothing typed is held behind it.
        vec![(
            "FAKE ANSWER\n",
            vec![
                line("/brief other"),
                line("/other = review it"),
                line("yes"),
                Event::InputClosed,
            ],
        )],
        None,
        (Duration::ZERO, false),
    );
    held.unwrap();
    let (briefed, previewed) = drawn.split_once("(starting Other)\n").unwrap();
    let briefed = briefed
        .strip_prefix(
            "Fake 1.0\n\
             (The developer saved memory #1 for this folder: Other reviews, never writes)\n\
             (each agent here is told it with its next message, and each session that starts \
             here opens with it)\n\
             (this folder's memories #1 went first: /memory shows them)\n\
             FAKE ANSWER\n\
             Other would be sent:\n",
        )
        .unwrap_or_else(|| panic!("{drawn}"));
    let opens = format!(
        "Other would first be given the memories saved for this folder:\n\
         {}\
         Before your message, Other would be sent this to catch it up:\n",
        quoted(&block)
    );
    let previewed = previewed
        .strip_prefix(&opens)
        .and_then(|rest| rest.split_once("? Send it to Other?"))
        .unwrap_or_else(|| panic!("{drawn}"))
        .0;
    // What /brief showed before it joined is what it was then shown it would be sent.
    assert_eq!(briefed, previewed);
    assert!(previewed.starts_with("  | (From Telmoni"), "{drawn}");
    assert!(
        previewed.contains("\n  | - The developer, to Fake: hello\n"),
        "{drawn}"
    );
    assert!(!previewed.contains("saved memory"), "{drawn}");
    // Shown for the yes, the new session's memories are not said again once sent.
    assert_eq!(drawn.matches("went first").count(), 1, "{drawn}");
    let rows = lines_of_record(&record);
    for to in ["Fake", "Other"] {
        assert!(
            rows.contains(&json!({ "given": to, "memories": [1], "text": block })),
            "{record}"
        );
    }
}

// A hand-over cut off as it was sent, retried in the chat reopened, goes to
// a new session: it is shown the folder's memories with what was saved, and
// is given them first.
#[test]
fn a_retried_hand_over_opens_its_new_session_with_the_folders_memories() {
    let checkout = Checkout::new();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = opening();
    writer.extend([
        keeping(&got("first")),
        chunk("FIRST ANSWER"),
        done(3, "end_turn"),
        keeping(&got("second")),
        chunk("SECOND ANSWER"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    // Saved once the session has opened: the next message catches it up.
    let (held, _, _, record) = chat_running(
        &checkout,
        writer,
        vec![line("hello")],
        Running {
            runs: Vec::new(),
            models: &[],
            // Once the turn has ended, so that nothing typed is held behind it.
            drawn: vec![
                then("FIRST ANSWER\n", || {
                    vec![line("/remember Tests run with make check"), line("again")]
                }),
                then("SECOND ANSWER", || vec![Event::InputClosed]),
            ],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    // The chat ended as it was sending: what came after is lost.
    let lines: Vec<&str> = record.lines().collect();
    let sending = lines
        .iter()
        .position(|line| line.contains(r#""stage":"sending""#))
        .unwrap();
    let cut: String = lines[..=sending]
        .iter()
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(checkout.0.join("chats").join("one.jsonl"), cut).unwrap();

    let mut writer = opening();
    writer.extend([
        keeping(&got("retried")),
        chunk("RETRIED ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/retry")],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: vec![then("RETRIED ANSWER", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let block = memories_block(&[(1, "Tests run with make check")]);
    assert_eq!(kept(&got("first")), ["hello"]);
    let second = kept(&got("second"));
    assert_eq!(second.len(), 2, "{second:?}");
    assert!(!second[0].contains(MEMORIES), "{}", second[0]);
    // Its catch-up, built for the first session, goes as it was saved: it
    // tells of the memory the new session's block also holds.
    assert!(second[0].contains("saved memory #1"), "{}", second[0]);
    let retried = kept(&got("retried"));
    assert_eq!(retried, [block.as_str(), second[0].as_str(), "again"]);
    let start = format!(
        "(last handoff from fake to fake: delivery unknown. /retry previews a possible \
         duplicate and asks before sending)\n\
         fake would first be given the memories saved for this folder:\n\
         {}\
         Saved context:\n",
        quoted(&block)
    );
    assert!(hints.starts_with(&start), "{hints}");
    assert!(
        hints.ends_with(
            "Saved message:\n\
             \x20 | again\n\
             ? Send this to fake? yes sends it; no cancels the retry\n"
        ),
        "{hints}"
    );
    assert!(!drawn.contains("went first"), "{drawn}");
}

// Where the memories cannot be read or written, that is said, nothing is
// saved, and a session opens with none: the message still goes.
#[test]
fn memories_that_cannot_be_read_are_said_and_none_is_given() {
    let checkout = Checkout::new();
    std::fs::create_dir_all(checkout.0.join("memories.jsonl")).unwrap();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = opening();
    writer.extend([
        keeping(&got("first")),
        chunk("FIRST ANSWER"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/remember a fact"), line("/memory"), line("hello")],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: vec![then("FIRST ANSWER", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: false,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(kept(&got("first")), ["hello"]);
    let (written, read) = hints.split_once('\n').unwrap();
    assert!(
        written.starts_with("(not remembered: the record of memories could not be written: "),
        "{hints}"
    );
    assert!(
        read.starts_with("(this folder's memories could not be read: "),
        "{hints}"
    );
    assert_eq!(hints.lines().count(), 2, "{hints}");
    let (opened, answered) = drawn.split_once("\nFIRST ANSWER").unwrap();
    assert!(
        opened
            .starts_with("Fake 1.0\n(this folder's memories could not be read, so none is given: "),
        "{drawn}"
    );
    assert_eq!(opened.lines().count(), 2, "{drawn}");
    assert_eq!(answered, "\n");
}
