//! The board of who is at work.

use super::*;

/// The board's first line.
const BOARD_HEAD: &str = "Board · Up and Down pick · Enter opens one · q goes back to the chat";

// `/board` lists the writer and each run on the whole screen: how each
// stands and what it works on, its plan as its agent last reported it,
// the files it changed and what it said it used. A row opened shows its
// turns; `q` goes back to the list, then to the chat, and nothing was sent.
#[test]
fn the_board_lists_the_writer_and_each_run_and_opens_one() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("look"),
        update(
            "plan",
            json!({ "entries": [
                { "content": "read", "priority": "high", "status": "completed" },
                { "content": "write", "priority": "low", "status": "in_progress" },
            ] }),
        ),
        update("usage_update", json!({ "used": 1200, "size": 200_000 })),
        chunk("looked"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 7, "inputTokens": 5, "outputTokens": 2 }),
        ),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut frames = Vec::new();
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = look")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![then("(run #1 changed no file in its copy)", || {
                vec![line("/board")]
            })],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: Some((
                &mut frames,
                vec![
                    then("> Writer · Fake · idle", || vec![key(Key::Down)]),
                    then("> #1 · run · Runner", || vec![key(Key::Open)]),
                    then("Up and Down scroll", || vec![key(Key::Back)]),
                    then("> #1 · run · Runner", || {
                        vec![key(Key::Back), line("/quit")]
                    }),
                ],
            )),
        },
    );
    held.unwrap();
    let listed = |picked: usize| {
        let mark = |at: usize| if at == picked { "> " } else { "  " };
        Some(vec![
            BOARD_HEAD.to_owned(),
            format!("{}Writer · Fake · idle", mark(0)),
            format!("{}#1 · run · Runner · finished  look", mark(1)),
            "    plan: 1 of 2 done, now: write · files: none in its copy · used: 7 tokens in \
             1 turn, context 1.2k of 200.0k"
                .to_owned(),
        ])
    };
    let opened = [
        "#1 · run · Runner · Up and Down scroll · q goes back to the list",
        "#1 · run · Runner · finished  look",
        "plan: 1 of 2 done, now: write",
        "  done   read",
        "  now    write",
        "files: none in its copy",
        "used: 7 tokens in 1 turn, context 1.2k of 200.0k",
        "",
        "> look",
        "",
        "[Runner · run #1]",
        "Run task: look",
        "finished",
        "looked",
        "It changed no file in its own copy of the repository.",
    ];
    assert_eq!(
        frames,
        [
            Some(Vec::new()),
            listed(0),
            listed(1),
            Some(opened.map(str::to_owned).to_vec()),
            listed(1),
            None,
        ]
    );
    // The board drew nothing in the chat, and sent nothing to anyone.
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | looked\n\
         (run #1 changed no file in its copy)\n"
    );
    assert_eq!(
        hints.split_once("Start this run?\n").unwrap().1,
        "(run #1 · Runner · starting, from the files as they are now)\n\
         (run #1 · Runner · working)\n"
    );
}

// A run's permission request made while the board shows waits there, the
// run listed as needing it, and is shown once the person goes back to the
// chat, where a line answers it.
#[test]
fn a_permission_request_made_while_the_board_shows_waits_on_it() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let release = checkout.0.join("release");
    support::fifo(&release);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("make"),
        shell(&format!("read -r go <'{}'", release.display())),
        permission("r5", "make it"),
        answered("r5", "selected", Some("allow")),
        chunk("made\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut frames = Vec::new();
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = make")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![typing("(run #1 changed no file in its copy)", "/quit")],
            beside: vec![
                typing("(run #1 · Runner · working)", "/board"),
                typing("? run #1 · Runner: make it\n", "1"),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: Some((
                &mut frames,
                vec![
                    then("> Writer · Fake · idle", || {
                        std::fs::write(&release, "go\n").unwrap();
                        Vec::new()
                    }),
                    then("waits for you: make it", || vec![key(Key::Back)]),
                ],
            )),
        },
    );
    held.unwrap();
    let listed = |run: &str| {
        let mut lines = vec![
            BOARD_HEAD.to_owned(),
            "> Writer · Fake · idle".to_owned(),
            format!("  #1 · run · Runner · {run}"),
        ];
        if run.starts_with("needs permission") {
            lines.push("    waits for you: make it".to_owned());
        }
        Some(lines)
    };
    assert_eq!(
        frames,
        [
            Some(Vec::new()),
            listed("working  make"),
            listed("needs permission  make"),
            None,
        ]
    );
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | made\n\
         (run #1 changed no file in its copy)\n"
    );
    // The request was shown only once the board was gone.
    assert_eq!(
        hints.split_once("Start this run?\n").unwrap().1,
        "(run #1 · Runner · starting, from the files as they are now)\n\
         (run #1 · Runner · working)\n\
         ? run #1 · Runner: make it\n\
         \x20 1) Allow   2) Always allow   3) Reject\n"
    );
}

// A run whose turn ends while the board shows is listed as it ended, with
// the files it changed, without the board being opened again.
#[test]
fn a_run_that_ends_while_the_board_shows_is_listed_with_its_files() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let release = checkout.0.join("release");
    support::fifo(&release);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("make"),
        shell(&format!("read -r go <'{}'", release.display())),
        shell("printf 'b\\n' >b.txt"),
        chunk("made\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut frames = Vec::new();
    let (held, drawn, _, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = make")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: Vec::new(),
            beside: vec![typing("(run #1 · Runner · working)", "/board")],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: Some((
                &mut frames,
                vec![
                    then("> Writer · Fake · idle", || {
                        std::fs::write(&release, "go\n").unwrap();
                        Vec::new()
                    }),
                    then("files: added b.txt", || vec![key(Key::Back), line("/quit")]),
                ],
            )),
        },
    );
    held.unwrap();
    let listed = |run: &[&str]| {
        let mut lines = vec![BOARD_HEAD.to_owned(), "> Writer · Fake · idle".to_owned()];
        lines.extend(run.iter().map(|line| (*line).to_owned()));
        Some(lines)
    };
    assert_eq!(
        frames,
        [
            Some(Vec::new()),
            listed(&["  #1 · run · Runner · working  make"]),
            listed(&[
                "  #1 · run · Runner · finished  make",
                "    files: added b.txt · used: 1 turn said nothing",
            ]),
            None,
        ]
    );
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | made\n\
         (run #1 changed 1 file in its copy: added b.txt)\n"
    );
}

// Any other question takes the screen back from the board, to be answered
// at the chat; a key pressed as the board went acts on nothing.
#[test]
fn a_question_takes_the_screen_back_from_the_board() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut frames = Vec::new();
    let mut no = |asked: &str| (asked == "yes or no? ").then_some("no");
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![
            line("/board"),
            line("/run runner = look"),
            key(Key::Down),
            key(Key::Open),
        ],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: Vec::new(),
            beside: vec![typing("(run declined)", "/quit")],
            answer: &mut no,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: Some((&mut frames, Vec::new())),
        },
    );
    held.unwrap();
    assert_eq!(frames, [Some(Vec::new()), None]);
    assert_eq!(drawn, "Fake 1.0\n");
    assert_eq!(
        hints,
        format!(
            "Run by Runner\n\
             {REACH}\n\
             Task:\n\
             \x20 | look\n\
             Start this run?\n\
             (run declined)\n"
        )
    );
    assert_eq!(rows_of_runs(&record), Vec::<serde_json::Value>::new());
}

// Where no terminal can show the board, `/board` says so and sends
// nothing: what /runs lists is there instead.
#[test]
fn the_board_is_shown_only_at_a_terminal() {
    const NO_BOARD: &str = "(the board needs the chat at a terminal: /runs lists the writer, \
        and each review and run)\n";
    let quiet = || {
        let mut steps = opening();
        steps.push(Step::UntilInputCloses);
        steps
    };
    let (held, drawn, hints) = chat_at_a_terminal(
        quiet(),
        vec![line("/board"), Event::InputClosed],
        vec![],
        Some(vec![]),
    );
    held.unwrap();
    assert_eq!((drawn.as_str(), hints.as_str()), ("Fake 1.0\n", NO_BOARD));
    let (held, drawn) = chat(quiet(), vec![line("/board"), Event::InputClosed], vec![]);
    held.unwrap();
    assert_eq!(drawn, format!("Fake 1.0\n{NO_BOARD}"));
}

// A review on the board: how it stands, with the plan its agent reported,
// and, opened, its question and what it has answered so far, then all of
// it once it has ended.
#[test]
fn the_board_shows_a_reviews_plan_and_its_answer_as_it_comes() {
    use telmoni::chat::reviews::Worker;
    let dir = scratch();
    let release = dir.join("release");
    support::fifo(&release);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    plant_agent(&dir.join("writer"), &writer);
    let mut review = opening_offering(offering("small", &[("small", "Small")]));
    review.extend([
        prompt("look it over"),
        update(
            "plan",
            json!({ "entries": [
                { "content": "read the change", "priority": "high", "status": "in_progress" },
            ] }),
        ),
        chunk("one thing"),
        shell(&format!("read -r go <'{}'", release.display())),
        chunk(", and another"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    plant_agent(&dir.join("review"), &review);
    let (tx, rx) = channel();
    let agent = Agent::start(&dir.join("writer"), &[], &dir, None, {
        let tx = tx.clone();
        move |message| {
            let _ = tx.send(Event::Agent(0, message));
        }
    })
    .unwrap();
    tx.send(line("/ask reviewer look it over")).unwrap();
    let mut drawn = Acting {
        text: Vec::new(),
        from: 0,
        thens: VecDeque::new(),
        sender: tx.clone(),
    };
    let mut hints = Acting {
        text: Vec::new(),
        from: 0,
        thens: VecDeque::from([typing("(review #1 · reviewer · Small · working)", "/board")]),
        sender: tx.clone(),
    };
    let mut frames = Vec::new();
    let mut showing = Showing {
        frames: Some(&mut frames),
        thens: VecDeque::from([
            then("now: read the change", || {
                vec![key(Key::Down), key(Key::Open)]
            }),
            then("[so far]", || {
                std::fs::write(&release, "go\n").unwrap();
                Vec::new()
            }),
            then("[reviewer · Small · review #1]", || {
                vec![key(Key::Back), key(Key::Back), line("/quit")]
            }),
        ]),
        sender: tx.clone(),
    };
    let mut board = |frame| showing.show(frame);
    let shown = std::cell::Cell::new(None);
    let mut editor = |question: Option<telmoni::chat::Question>| {
        if question != shown.get()
            && let Some((time, "yes or no? ")) = question
        {
            tx.send(Event::Edited("yes".to_owned(), Some(time)))
                .unwrap();
        }
        shown.set(question);
    };
    let launch = |id: &str, number, question: String| {
        assert_eq!((id, number), ("reviewer", 1));
        let (cwd, command) = (dir.clone(), dir.join("review"));
        Ok(Worker::start(
            number,
            question,
            tx.clone(),
            move |_, sink| Ok((Agent::start(&command, &[], &cwd, None, sink)?, cwd)),
        ))
    };
    run(
        agent,
        &rx,
        &mut drawn,
        Some(Terminal {
            hint: &mut hints,
            prompt: Some(&mut editor),
            names: None,
            board: Some(&mut board),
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
            record: Some(dir.join("chat.jsonl")),
            files: None,
        },
    )
    .unwrap();
    showing.done();
    let frame = |lines: &[&str]| Some(lines.iter().map(|line| (*line).to_owned()).collect());
    let listed = frame(&[
        BOARD_HEAD,
        "> Writer · Fake · idle",
        "  #1 · review · reviewer · Small · working  look it over",
        "    plan: 0 of 1 done, now: read the change",
    ]);
    let ended = frame(&[
        "#1 · review · reviewer · Small · Up and Down scroll · q goes back to the list",
        "#1 · review · reviewer · Small · finished  look it over",
        "plan: 0 of 1 done, now: read the change",
        "  now    read the change",
        "used: 1 review said nothing",
        "",
        "> look it over",
        "",
        "[reviewer · Small · review #1]",
        "Review question: look it over",
        "finished",
        "one thing, and another",
    ]);
    assert!(frames.contains(&listed), "{frames:#?}");
    assert!(frames.contains(&ended), "{frames:#?}");
    assert_eq!(frames.last(), Some(&None));
    let drawn = String::from_utf8(drawn.text).unwrap();
    assert!(
        drawn.ends_with(
            "[reviewer · Small · review #1 · finished]\n\
             \x20 | one thing, and another\n"
        ),
        "{drawn}"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

// The writer opened on the board: what it was sent and what it answered.
#[test]
fn the_board_opens_the_writer_on_its_turns() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut writer = opening();
    writer.extend([
        prompt("go"),
        chunk("answer"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 7, "inputTokens": 5, "outputTokens": 2 }),
        ),
        Step::UntilInputCloses,
    ]);
    let mut frames = Vec::new();
    let (held, _, _, _) = chat_running(
        &checkout,
        writer,
        vec![line("go")],
        Running {
            runs: Vec::new(),
            models: &[],
            drawn: Vec::new(),
            beside: vec![then("7 this chat", || vec![line("/board")])],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: Some((
                &mut frames,
                vec![
                    then("> Writer · Fake · idle", || vec![key(Key::Open)]),
                    then("Up and Down scroll", || {
                        vec![key(Key::Back), key(Key::Back), line("/quit")]
                    }),
                ],
            )),
        },
    );
    held.unwrap();
    let mut opened = frames.get(2).cloned().flatten().unwrap();
    let turns = opened.split_off(opened.iter().position(|line| line == "> go").unwrap());
    assert_eq!(turns, ["> go", "", "[Fake]", "answer"]);
}
