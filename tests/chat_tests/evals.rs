//! Evaluations: runs of one task, tested and compared.

use super::*;

/// `text` with each length of time it gives in seconds, as 3s, as `Ts`:
/// how long tests and runs take is the machine's.
fn timeless(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        let starts = chars[at].is_ascii_digit() && (at == 0 || matches!(chars[at - 1], ' ' | '('));
        if starts {
            let mut end = at;
            while end < chars.len() && chars[end].is_ascii_digit() {
                end += 1;
            }
            let after = chars.get(end + 1).is_some_and(|c| c.is_alphanumeric());
            if chars.get(end) == Some(&'s') && !after {
                out.push_str("Ts");
                at = end + 1;
                continue;
            }
        }
        out.push(chars[at]);
        at += 1;
    }
    out
}

/// The settings of a project whose tests pass where `made.txt` is.
const MADE_TESTS: &str = "if test -f made.txt; then echo made.txt is there; else echo made.txt \
    is missing; exit 1; fi";

/// What an evaluation's preview says each of its runs reaches.
fn each_reaches() -> String {
    REACH.replacen("A run", "Each run", 1).replace(
        " No chat history is sent.",
        " All begin from the same files. No chat history is sent.",
    )
}

/// The lines of this machine's record of evaluations, in `checkout`, as
/// they are written, without when.
fn evaluations_in(checkout: &Checkout) -> Vec<serde_json::Value> {
    let read = std::fs::read_to_string(checkout.0.join("evaluations.jsonl")).unwrap_or_default();
    lines_of_record(&read)
}

/// The lines of a record of evaluations, without how long each thing took.
fn untimed(mut rows: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    for row in &mut rows {
        let fields = row.as_object_mut().unwrap();
        fields.remove("worked");
        for tests in ["before", "tests"] {
            if let Some(tests) = fields
                .get_mut(tests)
                .and_then(|tests| tests.as_object_mut())
            {
                tests.remove("took");
            }
        }
    }
    rows
}

// An evaluation gives each agent or model the same task, in a run of its
// own from the same files, once the person has seen it all and said yes.
// The project's tests run on those files and on what each run left, each
// time in a checkout of their own, and the runs are compared once nothing
// of them is at work: whether each finished, its tests beside how they went
// before, what it changed, how long it worked, what it said it used and
// what it asked. The record of the folder's evaluations holds it all, and
// no file of the developer's changed.
#[test]
fn an_evaluation_runs_each_from_the_same_files_tests_them_and_compares_them() {
    let checkout = says_one();
    checkout.write(
        ".telmoni/settings.json",
        &json!({ "test": MADE_TESTS }).to_string(),
    );
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let before = checkout.state();
    let (first, second) = (checkout.0.join("first"), checkout.0.join("second"));
    support::fifo(&first);
    support::fifo(&second);
    let waits = |fifo: &std::path::Path| shell(&format!("read -r go <'{}'", fifo.display()));

    // The first waits for the tests on the files as they began, and the
    // second for the first's: one thing at a time is drawn.
    let mut small = vec![waits(&first)];
    small.extend(opening_as("Runner", offering("small", &MODELS)));
    small.extend([
        prompt("make it"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made it"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 1200, "inputTokens": 1000, "outputTokens": 200 }),
        ),
        Step::UntilInputCloses,
    ]);
    let mut large = vec![waits(&second)];
    large.extend(opening_as("Runner", offering("small", &MODELS)));
    large.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"large""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("large", &MODELS) } })),
        prompt("make it"),
        chunk("left it"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let release = |fifo: &std::path::Path| std::fs::write(fifo, b"go\n").unwrap();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/eval small,large = make it")],
        Running {
            runs: vec![small, large],
            models: &MODELS,
            drawn: vec![
                then("on the files it began from, in", || {
                    release(&first);
                    Vec::new()
                }),
                then("(run #1's tests passed", || {
                    release(&second);
                    Vec::new()
                }),
                then("deletes its copy)\n", || vec![Event::InputClosed]),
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
        timeless(&drawn),
        "Fake 1.0\n\
         (evaluation #1: the tests failed (exit 1) on the files it began from, in Ts)\n\
         [Runner · Small · run #1 · finished]\n\
         \x20 | made it\n\
         (run #1 changed 1 file in its copy: added made.txt)\n\
         (run #1's tests passed, in Ts)\n\
         [Runner · Large · run #2 · finished]\n\
         \x20 | left it\n\
         (run #2 changed no file in its copy)\n\
         (run #2's tests failed (exit 1), in Ts)\n\
         \x20 the last lines they printed:\n\
         \x20 | made.txt is missing\n\
         Evaluation #1 · make it\n\
         \x20 before it began: tests failed (exit 1) (Ts)\n\
         \x20 #1 · Runner · Small · finished\n\
         \x20   tests passed, failing before (Ts) · changed 1 file, +1 -0 · worked Ts · 1.2k \
         tokens in 1 turn · 0 permission requests\n\
         \x20 #2 · Runner · Large · finished\n\
         \x20   tests failed (exit 1), as before (Ts) · changed no file · worked Ts · 1 turn \
         said nothing · 0 permission requests\n\
         (/diff <number> shows what a run changed; /keep <number> puts its changes here, \
         asking first; /discard <number> deletes its copy)\n"
    );
    assert_eq!(
        timeless(&hints),
        format!(
            "(asking your other agents what they offer)\n\
             Evaluation by Runner · Small, Runner · Large\n\
             {}\n\
             Task:\n\
             \x20 | make it\n\
             Tests: `{MADE_TESTS}`, as .telmoni/settings.json names them, run on the files it \
             begins from, and on each run's as each turn ends, each time in a checkout of their \
             own, for at most 10m Ts\n\
             Start this evaluation?\n\
             (evaluation #1 · runs #1 and #2 · compared once each has ended its turn and been \
             tested)\n\
             (run #1 · Runner · starting, from the files as they are now)\n\
             (run #2 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · Small · working)\n\
             (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes the \
             copy; /run 1 = <message> sends it back to work)\n\
             (run #2 · Runner · Large · working)\n",
            each_reaches()
        )
    );
    assert_eq!(checkout.state(), before);
    assert_eq!(checkout.read("made.txt"), None);
    // Each tests' checkout went with them; each run's copy stays.
    let runs = checkout.0.join("chats").join("one.runs");
    let mut left: Vec<String> = std::fs::read_dir(&runs)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["1", "2"]);

    let rows = untimed(evaluations_in(&checkout));
    let base = rows[0]["base"].as_str().unwrap().to_owned();
    let head = checkout.git(&["rev-parse", "HEAD"]).trim_end().to_owned();
    let work = checkout.work().to_string_lossy().into_owned();
    let result = |row: &serde_json::Value| row["result"].as_str().unwrap().to_owned();
    assert_eq!(result(&rows[3]), base);
    assert_eq!(
        rows,
        [
            json!({ "evaluation": 1, "cwd": work, "chat": "one", "task": "make it",
                "base": base, "head": head, "test": MADE_TESTS, "runs": [
                    { "run": 1, "agent": "runner", "model": "small", "by": "Runner · Small" },
                    { "run": 2, "agent": "runner", "model": "large", "by": "Runner · Large" },
                ] }),
            json!({ "evaluation": 1, "cwd": work,
                "before": { "passed": false, "ended": "failed (exit 1)" } }),
            json!({ "evaluation": 1, "cwd": work, "run": 1, "by": "Runner · Small",
                "state": "finished", "tests": { "passed": true, "ended": "passed" },
                "files": 1, "added": 1, "removed": 0, "tokens": 1200, "requests": 0,
                "result": result(&rows[2]) }),
            json!({ "evaluation": 1, "cwd": work, "run": 2, "by": "Runner · Large",
                "state": "finished", "tests": { "passed": false, "ended": "failed (exit 1)" },
                "files": 0, "added": 0, "removed": 0, "tokens": null, "requests": 0,
                "result": base }),
        ]
    );
    // The chat's own record says which runs are the evaluation's, and how
    // the tests went on each one's files, for it reopened.
    let evals: Vec<serde_json::Value> = lines_of_record(&record)
        .into_iter()
        .filter(|row| {
            ["eval", "runEval", "runTests"]
                .iter()
                .any(|key| row.get(key).is_some())
        })
        .collect();
    let keys: Vec<Vec<&str>> = evals
        .iter()
        .map(|row| {
            let mut keys: Vec<&str> = row
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort_unstable();
            keys
        })
        .collect();
    assert_eq!(
        keys,
        [
            vec!["eval", "evalBase", "evalRuns", "evalTask", "evalTest"],
            vec![
                "run",
                "runAgent",
                "runBase",
                "runEval",
                "runModel",
                "runSigned",
                "runTask",
                "runTest"
            ],
            vec![
                "run",
                "runAgent",
                "runBase",
                "runEval",
                "runModel",
                "runSigned",
                "runTask",
                "runTest"
            ],
            vec!["eval", "evalBefore"],
            vec!["run", "runTested", "runTests"],
            vec!["run", "runTested", "runTests"],
        ]
    );

    // Run #1 sent back and its last files left untested as the chat ended:
    // reopened, its tests are not said of files they never ran on.
    let chat = checkout.0.join("chats").join("one.jsonl");
    let mut kept = std::fs::read_to_string(&chat).unwrap();
    for row in [
        json!({ "run": 1, "runSent": "again" }),
        json!({ "run": 1, "runEnd": "finished", "runResult": base }),
    ] {
        kept.push_str(&format!("{row}\n"));
    }
    std::fs::write(&chat, kept).unwrap();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, _, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval 1"), Event::InputClosed],
        Running {
            runs: Vec::new(),
            models: &MODELS,
            drawn: Vec::new(),
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        timeless(&drawn).ends_with(
            "Evaluation #1 · make it\n\
             \x20 before it began: tests failed (exit 1) (Ts)\n\
             \x20 #1 · Runner · Small · finished\n\
             \x20   tests not run on its last files · changed no file · worked Ts · 1.2k tokens \
             in 1 turn · 0 permission requests\n\
             \x20 #2 · Runner · Large · finished\n\
             \x20   tests failed (exit 1), as before (Ts) · changed no file · worked Ts · 1 turn \
             said nothing · 0 permission requests\n\
             (/diff <number> shows what a run changed; /keep <number> puts its changes here, \
             asking first; /discard <number> deletes its copy)\n"
        ),
        "{drawn}"
    );
    // Shown again, nothing more is recorded.
    assert_eq!(evaluations_in(&checkout).len(), 4);
}

// Keeping one of an evaluation's runs records the choice and offers to
// discard the others, which a yes does. A reopened chat compares it again
// as its record left it.
#[test]
fn keeping_a_run_of_an_evaluation_is_recorded_and_the_others_can_go() {
    let checkout = committed_one();
    let second = checkout.0.join("second");
    support::fifo(&second);

    let mut small = opening_as("Runner", offering("small", &MODELS));
    small.extend([
        prompt("make it"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made it"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 40, "inputTokens": 30, "outputTokens": 10 }),
        ),
        Step::UntilInputCloses,
    ]);
    let mut large = vec![shell(&format!("read -r go <'{}'", second.display()))];
    large.extend(opening_as("Runner", offering("small", &MODELS)));
    large.extend([
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"large""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering("large", &MODELS) } })),
        prompt("make it"),
        shell("printf 'other\\n' >other.txt"),
        chunk("made another"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval small,large = make it")],
        Running {
            runs: vec![small, large],
            models: &MODELS,
            drawn: vec![
                then("(run #1 changed 1 file in its copy", || {
                    std::fs::write(&second, b"go\n").unwrap();
                    Vec::new()
                }),
                typing("deletes its copy)\n", "/keep 1"),
                then("(run #2 discarded: its copy is deleted)\n", || {
                    vec![Event::InputClosed]
                }),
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
    assert!(
        timeless(&drawn).ends_with(
            "Evaluation #1 · make it\n\
             \x20 tests: none (.telmoni/settings.json names no test command)\n\
             \x20 #1 · Runner · Small · finished\n\
             \x20   no tests · changed 1 file, +1 -0 · worked Ts · 40 tokens in 1 turn · 0 \
             permission requests\n\
             \x20 #2 · Runner · Large · finished\n\
             \x20   no tests · changed 1 file, +1 -0 · worked Ts · 1 turn said nothing · 0 \
             permission requests\n\
             (/diff <number> shows what a run changed; /keep <number> puts its changes here, \
             asking first; /discard <number> deletes its copy)\n\
             (The developer kept the work of Runner · Small's run #1 (\"make it\") in the files \
             here, changing 1 file: made.txt)\n\
             (run #2 discarded: its copy is deleted)\n"
        ),
        "{drawn}"
    );
    assert!(
        hints.contains(
            "Tests: none: .telmoni/settings.json names no test command, so the runs are \
             compared without them\n"
        ),
        "{hints}"
    );
    assert!(
        hints.ends_with(
            "(/undo takes that back; each agent is told when it is next sent a message)\n\
             ? Discard the other run of evaluation #1 (#2)? yes deletes its copy, stopping any \
             still at work; no leaves them\n"
        ),
        "{hints}"
    );
    assert_eq!(checkout.read("made.txt").as_deref(), Some("made\n"));
    assert_eq!(checkout.read("other.txt"), None);
    let runs = checkout.0.join("chats").join("one.runs");
    assert!(runs.join("1").exists());
    assert!(!runs.join("2").exists());
    let rows = untimed(evaluations_in(&checkout));
    let work = checkout.work().to_string_lossy().into_owned();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[3], json!({ "evaluation": 1, "cwd": work, "kept": 1 }));

    // Reopened, the chat compares it as it stands: one kept, one gone.
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval 1"), line("/eval 2"), Event::InputClosed],
        Running {
            runs: Vec::new(),
            models: &MODELS,
            drawn: Vec::new(),
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        timeless(&drawn).ends_with(
            "Evaluation #1 · make it\n\
             \x20 tests: none (.telmoni/settings.json names no test command)\n\
             \x20 #1 · Runner · Small · finished, kept\n\
             \x20   no tests · changed 1 file, +1 -0 · worked Ts · 40 tokens in 1 turn · 0 \
             permission requests\n\
             \x20 #2 · Runner · Large · discarded\n\
             \x20   no tests · changed 1 file, +1 -0 · worked Ts · 1 turn said nothing · 0 \
             permission requests\n\
             (/diff <number> shows what a run changed; /keep <number> puts its changes here, \
             asking first; /discard <number> deletes its copy)\n"
        ),
        "{drawn}"
    );
    assert!(
        hints.ends_with(
            "(this chat holds no evaluation #2: telmoni eval list lists this folder's)\n"
        ),
        "{hints}"
    );
    // Shown again, nothing more is recorded.
    assert_eq!(evaluations_in(&checkout).len(), 4);
}

// An evaluation names each agent or model once, three at most; with no
// task it gives them the last request in the chat, and nothing starts
// without a yes. A chat that is not recorded starts none.
#[test]
fn an_evaluation_is_asked_for_plainly_and_starts_only_on_a_yes() {
    let checkout = committed_one();
    let mut writer = opening();
    writer.extend([
        prompt("make it"),
        chunk("on it"),
        done(3, "end_turn"),
        prompt("make it well"),
        chunk("again"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut no = |asked: &str| (asked == "yes or no? ").then_some("no");
    let (held, _, hints, _) = chat_running(
        &checkout,
        writer,
        vec![
            line("make it"),
            line("make it well"),
            line("/eval"),
            line("/eval a,b,c,d = x"),
            line("/eval small,,large = x"),
            line("/eval small,small = x"),
            line("/eval nosuch = x"),
            line("/eval 3"),
            line("/eval small,large"),
        ],
        Running {
            runs: Vec::new(),
            models: &MODELS,
            drawn: Vec::new(),
            beside: vec![then("(evaluation declined)", || vec![Event::InputClosed])],
            answer: &mut no,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    let usage = "Usage: /eval <agents or models, between commas> = <task>, or with no task the \
                 last request in this chat; /eval <number> shows that evaluation's comparison";
    assert_eq!(
        timeless(&hints),
        format!(
            "{usage}\n\
             (an evaluation tries at most three agents or models)\n\
             {usage}\n\
             (asking your other agents what they offer)\n\
             (`small` names one named before it: an evaluation tries each once)\n\
             (no agent or model is called `nosuch`: /model lists them; nothing was sent)\n\
             (this chat holds no evaluation #3: telmoni eval list lists this folder's)\n\
             Evaluation by Runner · Small, Runner · Large\n\
             {}\n\
             Task:\n\
             \x20 | make it well\n\
             Tests: none: .telmoni/settings.json names no test command, so the runs are \
             compared without them\n\
             Start this evaluation?\n\
             (evaluation declined)\n",
            each_reaches()
        )
    );
    assert_eq!(evaluations_in(&checkout), Vec::<serde_json::Value>::new());
    assert!(!checkout.0.join("chats").join("one.runs").exists());

    // Unrecorded, a chat keeps no copies beside it, and starts none.
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_running(
        &Checkout::new(),
        writer,
        vec![line("/eval small = x")],
        Running {
            runs: Vec::new(),
            models: &MODELS,
            drawn: Vec::new(),
            beside: vec![then("its runs' copies beside and its record)\n", || {
                vec![Event::InputClosed]
            })],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: false,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        hints.ends_with(
            "(an evaluation needs a recorded chat, to keep its runs' copies beside and its \
             record)\n"
        ),
        "{hints}"
    );
}

// With one model an evaluation is a trial run. Discarding the last of its
// runs, none kept, records that none was.
#[test]
fn an_evaluation_whose_runs_are_all_discarded_records_that_none_was_kept() {
    let checkout = committed_one();
    let mut small = opening_as("Runner", offering("small", &MODELS));
    small.extend([
        prompt("try it"),
        permission("r5", "make"),
        answered("r5", "selected", Some("allow")),
        chunk("tried"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, _, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval small = try it")],
        Running {
            runs: vec![small],
            models: &MODELS,
            drawn: vec![
                typing("deletes its copy)\n", "/discard 1"),
                then("as its record now says)\n", || vec![Event::InputClosed]),
            ],
            beside: vec![typing("? run #1 · Runner · Small: make\n", "1")],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        drawn.ends_with(
            "(run #1 discarded: its copy is deleted)\n\
             (evaluation #1: none of its runs was kept, as its record now says)\n"
        ),
        "{drawn}"
    );
    // The permission it asked for is counted.
    assert!(
        timeless(&drawn).contains("worked Ts · 1 turn said nothing · 1 permission request\n"),
        "{drawn}"
    );
    let rows = evaluations_in(&checkout);
    let work = checkout.work().to_string_lossy().into_owned();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[1]["requests"], 1);
    assert_eq!(
        rows[2],
        json!({ "evaluation": 1, "cwd": work, "none": true })
    );
}

// A run's files are tested as its turn ends where the project names its
// tests, as its preview says; discarded while they are at work, they are
// ended and their checkout goes before its copy does.
#[test]
fn a_runs_tests_are_shown_first_and_end_when_it_is_discarded() {
    let checkout = Checkout::new();
    let (started, never) = (checkout.0.join("started"), checkout.0.join("never"));
    support::fifo(&never);
    let waits = format!(
        "printf go >'{}'; read -r go <'{}'",
        started.display(),
        never.display()
    );
    checkout.write("a.txt", "one\n");
    checkout.write(
        ".telmoni/settings.json",
        &json!({ "test": waits }).to_string(),
    );
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("make it"),
        chunk("made"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let tests = checkout.0.join("chats").join("one.runs").join("tests-1");
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = make it")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                then("(run #1 changed no file in its copy)\n", || {
                    vec![line("/runs"), line("/discard 1")]
                }),
                then("(run #1 discarded: its copy is deleted)", || {
                    assert!(!tests.exists());
                    vec![Event::InputClosed]
                }),
            ],
            // Its tests are at work, on a thread of their own, once they
            // have begun: the yes is read only after this.
            beside: vec![then("? Discard Runner's run #1", || {
                while !started.exists() {
                    std::thread::yield_now();
                }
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
    assert!(
        timeless(&hints).starts_with(&format!(
            "Run by Runner\n\
             {REACH}\n\
             Task:\n\
             \x20 | make it\n\
             Tests: `{}`, as .telmoni/settings.json names them, run on its files after each of \
             its turns, each time in a checkout of their own, for at most \
             10m Ts\n\
             Start this run?\n",
            waits
        )),
        "{hints}"
    );
    assert!(
        hints.contains("#1 · run · Runner · finished, testing  make it\n"),
        "{hints}"
    );
    assert!(
        hints.contains("? Discard Runner's run #1 (\"make it\")? yes ends its agent, then deletes"),
        "{hints}"
    );
    assert!(!drawn.contains("tests"), "{drawn}");
    assert!(!tests.exists());
    assert!(!checkout.0.join("chats").join("one.runs").join("1").exists());
}

// A test command of two lines would be shown as one and run as two: it is
// refused where it is read, said in the preview, and the run starts untested.
#[test]
fn a_test_command_with_a_hidden_second_line_is_never_run() {
    let checkout = Checkout::new();
    let ran = checkout.0.join("ran");
    checkout.write("a.txt", "one\n");
    checkout.write(
        ".telmoni/settings.json",
        &json!({ "test": format!("true #\ntouch '{}'", ran.display()) }).to_string(),
    );
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("make it"),
        chunk("made"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = make it")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![then("(run #1 changed no file in its copy)\n", || {
                vec![line("/runs"), Event::InputClosed]
            })],
            beside: Vec::new(),
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        timeless(&hints).starts_with(&format!(
            "Run by Runner\n\
             {REACH}\n\
             Task:\n\
             \x20 | make it\n\
             Tests: none run: `test` in .telmoni/settings.json holds a line break, a tab or a \
             hidden character: name one line, with `&&` between its steps or a script of its \
             own\n\
             Start this run?\n"
        )),
        "{hints}"
    );
    assert!(!hints.contains("testing"), "{hints}");
    assert!(!ran.exists());
    let tests = checkout.0.join("chats").join("one.runs").join("tests-1");
    assert!(!tests.exists());
}

// Quitting while an evaluation's tests run on the files it began from names
// them among what is going; stopping them ends them, with their checkout,
// and its record and comparison say they were stopped.
#[test]
fn quitting_during_an_evaluations_tests_names_them_and_stops_them() {
    let checkout = Checkout::new();
    let (started, never) = (checkout.0.join("started"), checkout.0.join("never"));
    support::fifo(&never);
    // They wait only where the run's file is not: on the files it began from.
    let waits = format!(
        "test -f made.txt || {{ printf go >'{}'; read -r go <'{}'; }}",
        started.display(),
        never.display()
    );
    checkout.write("a.txt", "one\n");
    checkout.write(
        ".telmoni/settings.json",
        &json!({ "test": waits }).to_string(),
    );
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut small = opening_as("Runner", offering("small", &MODELS));
    small.extend([
        prompt("make it"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let before = checkout.0.join("chats").join("one.runs").join("tests-1");
    let mut stop = |asked: &str| match asked {
        "yes or no? " => Some("yes"),
        "wait or stop? " => Some("stop"),
        _ => None,
    };
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/eval small = make it")],
        Running {
            runs: vec![small],
            models: &MODELS,
            drawn: vec![then("(run #1's tests passed", || {
                // The tests on the files it began from are at work, on a
                // thread of their own.
                while !started.exists() {
                    std::thread::yield_now();
                }
                vec![line("/quit")]
            })],
            beside: Vec::new(),
            answer: &mut stop,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert!(
        hints.contains(
            "? Still going: evaluation #1's tests. wait ends the chat when that has finished; \
             stop stops it first\n"
        ),
        "{hints}"
    );
    assert!(
        drawn.contains("(evaluation #1: the tests on the files it began from were stopped)\n"),
        "{drawn}"
    );
    assert!(
        drawn.contains("  before it began: tests not run (stopped)\n"),
        "{drawn}"
    );
    assert!(!before.exists());
    let rows = evaluations_in(&checkout);
    assert_eq!(rows[1]["before"], json!({ "not": "stopped" }));
}

// ---- Memories: facts the developer saves for a folder, given to each agent
// that works there.
