//! Evaluations through the binary.

use super::*;

// `eval list` lists the evaluations held in the working directory, newest
// first, and `eval show` one of them, from the record beside the chats:
// another folder's are not listed, what a record holds is printed plainly,
// and a chat since forgotten is not offered to be reopened.
#[cfg(unix)]
#[test]
fn eval_lists_and_shows_this_folders_evaluations() {
    use serde_json::json;
    let sandbox = Sandbox::new();
    let none = sandbox.run(&["eval", "list"], &[]);
    assert!(none.status.success(), "{}", stderr(&none));
    assert_eq!(
        stdout(&none),
        "No evaluations held in this folder yet: telmoni eval \"<task>\" --models a,b starts \
         one\n"
    );
    let missing = sandbox.run(&["eval", "show", "1"], &[]);
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(
        stderr(&missing),
        "this folder holds no evaluation #1: telmoni eval list lists them\n"
    );

    let work = std::fs::canonicalize(sandbox.work()).unwrap();
    let work = work.to_str().unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // Another folder's, first in the file and under the same number, and
    // one numbered as no evaluation here is.
    let rows = [
        json!({ "evaluation": 1, "cwd": "/elsewhere", "at": now, "chat": "x",
            "task": "another folder's", "runs": [] }),
        json!({ "evaluation": 1, "cwd": work, "at": now - 7_200, "chat": "1-2",
            "task": "make it\nwell", "base": "b", "test": "make test", "runs": [
                { "run": 1, "agent": "runner", "model": "small", "by": "Runner · Small" },
                { "run": 2, "agent": "runner", "model": "large", "by": "Runner · Large" },
            ] }),
        json!({ "evaluation": 3, "cwd": "/elsewhere", "at": now, "chat": "x",
            "task": "another folder's third", "runs": [] }),
        json!({ "evaluation": 1, "cwd": work,
            "before": { "passed": false, "ended": "failed (exit 1)", "took": 3 } }),
        json!({ "evaluation": 1, "cwd": work, "run": 1, "by": "Runner · Small",
            "state": "finished", "tests": { "passed": true, "ended": "passed", "took": 2 },
            "files": 1, "added": 4, "removed": 1, "worked": 65, "tokens": 1200, "requests": 1,
            "result": "r" }),
        json!({ "evaluation": 1, "cwd": work, "run": 2, "by": "Runner · Large",
            "state": "failed (its agent ended)", "tests": null, "files": null, "added": null,
            "removed": null, "worked": 5, "tokens": null, "requests": 0, "result": null }),
        json!({ "evaluation": 1, "cwd": work, "kept": 1 }),
        json!({ "evaluation": 2, "cwd": work, "at": now - 30, "chat": "3-4",
            "task": "paint \u{1b}[31mevery\u{1b}[0m wall of the house, and then each of its \
                     doors and windows too",
            "runs": [{ "run": 3, "by": "Fake" }] }),
    ];
    let chats = sandbox.telmoni_dir().join("chats");
    std::fs::create_dir_all(chats.join("1-2.runs").join("1")).unwrap();
    std::fs::write(
        chats.join("1-2.jsonl"),
        format!("{}\n", json!({"started":1,"cwd":work})),
    )
    .unwrap();
    let record: String = rows.iter().map(|row| format!("{row}\n")).collect();
    std::fs::write(sandbox.telmoni_dir().join("evaluations.jsonl"), record).unwrap();

    let listed = sandbox.run(&["eval", "list"], &[]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    assert_eq!(
        stdout(&listed),
        "Evaluations held in this folder, newest first\n\
         \x20 #2  just now  undecided  paint [31mevery[0m wall of the house, and then each \
         of its d…\n\
         \x20 #1  2h ago  kept #1 (Runner · Small)  make it well\n\
         telmoni eval show <NUMBER> shows one\n"
    );
    let shown = sandbox.run(&["eval", "show", "1"], &[]);
    assert!(shown.status.success(), "{}", stderr(&shown));
    assert_eq!(
        stdout(&shown),
        "Evaluation #1, 2h ago\n\
         Task:\n\
         \x20 | make it\n\
         \x20 | well\n\
         Chat: 1-2 (telmoni resume 1-2 reopens it)\n\
         Tests: make test\n\
         \x20 before it began: tests failed (exit 1) (3s)\n\
         \x20 #1 · Runner · Small · finished\n\
         \x20   tests passed, failing before (2s) · changed 1 file, +4 -1 · worked 1m 05s · \
         1.2k tokens · 1 permission request\n\
         \x20   its copy is kept: /diff 1 in that chat shows it, /discard 1 deletes it\n\
         \x20 #2 · Runner · Large · failed (its agent ended)\n\
         \x20   not tested · what it changed was not read · worked 5s · no use reported · 0 \
         permission requests\n\
         Choice: kept #1 (Runner · Small)\n"
    );
    let shown = sandbox.run(&["eval", "show", "2"], &[]);
    assert!(shown.status.success(), "{}", stderr(&shown));
    assert_eq!(
        stdout(&shown),
        "Evaluation #2, just now\n\
         Task:\n\
         \x20 | paint [31mevery[0m wall of the house, and then each of its doors and windows \
         too\n\
         Chat: 3-4, since forgotten\n\
         Tests: none named\n\
         \x20 #3 · Fake · not compared yet\n\
         Choice: undecided\n"
    );
    let missing = sandbox.run(&["eval", "show", "3"], &[]);
    assert_eq!(missing.status.code(), Some(1));
    assert_eq!(
        stderr(&missing),
        "this folder holds no evaluation #3: telmoni eval list lists them\n"
    );
}

// A saved name that is not a chat's ID is never listed, suggested as a command or opened.
#[test]
fn saved_chat_ids_are_checked_before_listing_or_suggesting_a_command() {
    use serde_json::json;
    let sandbox = Sandbox::new();
    let work = sandbox.work();
    let config = sandbox.telmoni_dir();
    let env = [("TELMONI_CONFIG_DIR", config.to_str().unwrap())];
    let chats = config.join("chats");
    for id in ["one", "../outside", "1-2", "3-4-5"] {
        std::fs::create_dir_all(chats.join(format!("{id}.runs/1"))).unwrap();
        let opening = json!({"started":1, "cwd":work});
        std::fs::write(chats.join(format!("{id}.jsonl")), format!("{opening}\n")).unwrap();
    }
    let listed = sandbox.run(&["resume"], &env);
    assert!(listed.status.success(), "{}", stderr(&listed));
    let rows = stdout(&listed);
    assert!(
        rows.contains("  1-2  ") && rows.contains("  3-4-5  "),
        "{rows}"
    );
    assert!(!rows.contains("  one  "), "{rows}");
    for id in ["one", "../outside", "1-\u{1b}2"] {
        let start =
            json!({"evaluation":1,"cwd":work,"chat":id,"task":"still visible","runs":[{"run":1}]});
        let measured = json!({"evaluation":1,"cwd":work,"run":1,"state":"finished"});
        std::fs::write(
            config.join("evaluations.jsonl"),
            format!("{start}\n{measured}\n"),
        )
        .unwrap();
        let result = sandbox.run(&["eval", "show", "1"], &env);
        assert!(result.status.success(), "{}", stderr(&result));
        let shown = stdout(&result);
        assert!(
            shown.contains("still visible") && shown.contains("finished"),
            "{shown}"
        );
        assert!(
            !shown.contains("Chat:") && !shown.contains("its copy is kept"),
            "{shown}"
        );
        for command in ["resume", "forget"] {
            let refused = sandbox.run(&[command, id], &env);
            assert_eq!(refused.status.code(), Some(1));
            assert!(
                stderr(&refused).contains("a chat is named by digits"),
                "{id:?}"
            );
        }
    }
}

// An evaluation offers its chat only when a whole record line opened it in this folder.
#[test]
fn evaluation_actions_require_a_complete_chat_opening_in_this_folder() {
    use serde_json::json;
    let sandbox = Sandbox::new();
    let work = sandbox.work();
    let config = sandbox.telmoni_dir();
    let env = [("TELMONI_CONFIG_DIR", config.to_str().unwrap())];
    let chats = config.join("chats");
    std::fs::create_dir_all(chats.join("3-4-5.runs/1")).unwrap();
    let start = json!({"evaluation":1,"cwd":work,"chat":"3-4-5","task":"task","runs":[{"run":1}]});
    let measured = json!({"evaluation":1,"cwd":work,"run":1,"state":"finished"});
    std::fs::write(
        config.join("evaluations.jsonl"),
        format!("{start}\n{measured}\n"),
    )
    .unwrap();
    let here = json!({"started":3,"cwd":work});
    let elsewhere = json!({"started":3,"cwd":sandbox.home()});
    for (opening, expected) in [
        (None, false),
        (Some(format!("{elsewhere}\n")), false),
        (Some(here.to_string()), false),
        (Some(format!("{here}\n")), true),
        (Some(format!("\nbroken\n{here}\n")), true),
    ] {
        if let Some(opening) = opening {
            std::fs::write(chats.join("3-4-5.jsonl"), opening).unwrap();
        }
        let result = sandbox.run(&["eval", "show", "1"], &env);
        assert!(result.status.success(), "{}", stderr(&result));
        let shown = stdout(&result);
        assert!(shown.contains("finished"), "{shown}");
        assert_eq!(shown.contains("telmoni resume 3-4-5"), expected, "{shown}");
        assert_eq!(shown.contains("its copy is kept"), expected, "{shown}");
    }
}

// An evaluation is asked for with its task and the agents or models to try,
// between commas; and only at an interactive terminal, where it is shown for
// a yes before anything starts.
#[cfg(unix)]
#[test]
fn eval_names_its_task_and_models_and_needs_a_terminal() {
    let sandbox = Sandbox::new();
    let named = "name the task and the agents or models to try: telmoni eval \"<task>\" \
                 --models a,b\n";
    for args in [
        &["eval", "make it"][..],
        &["eval", "--models", "a,b"],
        &["eval", " ", "--models", "a,b"],
    ] {
        let refused = sandbox.run(args, &[]);
        assert_eq!(refused.status.code(), Some(1), "{args:?}");
        assert_eq!(stderr(&refused), named, "{args:?}");
    }
    let refused = sandbox.run(&["eval", "make it", "--models", "a, b"], &[]);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        stderr(&refused),
        "--models takes agents or models between commas, with no spaces: --models a,b\n"
    );
    let refused = sandbox.run(&["eval", "make it", "--models", "a,b"], &[]);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        stderr(&refused),
        "this asks for a yes before anything starts: run it at an interactive terminal\n"
    );
    assert!(stdout(&refused).is_empty());
    assert!(!sandbox.telmoni_dir().join("chats").exists());
    let help = sandbox.run(&["eval", "--help"], &[]);
    assert!(help.status.success());
    for part in [
        "Usage: telmoni eval [OPTIONS] [TASK]\n       telmoni eval <COMMAND>\n",
        "  list  List the evaluations held in this folder, newest first\n",
        "--models <NAMES>  The agents or models to try, between commas, as /model names them\n",
    ] {
        assert!(stdout(&help).contains(part), "{}", stdout(&help));
    }
}

// `eval` at a terminal begins a chat with the evaluation asked for, and on
// a yes gives the task to each model named, in a clone of its own. The
// project's tests run, in a checkout of their own, on the files as they began and on what each run left, and the runs
// are compared; nothing reaches the developer's files until one is kept,
// and then the other can go.
#[cfg(unix)]
#[test]
fn eval_at_a_terminal_tests_each_run_and_compares_them() {
    use serde_json::json;
    use support::{Step, chunk, done, offering, opening_as, shell};
    let sandbox = Sandbox::new();
    says_two_uncommitted(&sandbox);
    // Passes only where a run left made.txt.
    let tests =
        "[ ! -e .env ] || exit 33; [ -e made.txt ] || { echo made.txt is missing; exit 1; }";
    std::fs::create_dir_all(sandbox.work().join(".telmoni")).unwrap();
    std::fs::write(
        sandbox.work().join(".telmoni").join("settings.json"),
        json!({ "test": tests }).to_string(),
    )
    .unwrap();
    // One stand-in is the chat's agent and each run's, which is put on the
    // model named before it is given the task: only the one on small
    // makes a file.
    let models = [("small", "Small"), ("large", "Large"), ("medium", "Medium")];
    let put_on = |model: &str| {
        support::sending(&json!({ "jsonrpc": "2.0", "id": 3,
            "result": { "configOptions": offering(model, &models) } }))
    };
    let mut steps = vec![shell(r#"if [ "${PWD#*.runs/}" != "$PWD" ]; then"#)];
    steps.extend([shell("[ ! -e .env ] || exit 23")]);
    steps.extend(opening_as("Fake", offering("medium", &models)));
    steps.extend([
        shell("IFS= read -r line || exit 7"),
        shell(&format!(
            r#"case "$line" in *'"value":"small"'*) {}; made=yes ;; *) {}; made=no ;; esac"#,
            put_on("small"),
            put_on("large")
        )),
        shell("IFS= read -r line || exit 8"),
        shell(r#"if [ "$made" = yes ]; then printf 'made\n' >made.txt || exit 25; fi"#),
        chunk("done"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
        shell("else"),
    ]);
    steps.extend(opening_as("Fake", offering("medium", &models)));
    steps.extend([Step::UntilInputCloses, shell("fi")]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::running(
        &sandbox,
        &["eval", "make it", "--models", "small,large"],
        &path,
    );
    terminal.until("Evaluation by Fake · Small, Fake · Large".as_bytes());
    terminal.until(b"Start this evaluation?");
    terminal.confirm(b"(evaluation #1 ");
    terminal.until("Evaluation #1 · make it".as_bytes());
    terminal.until(b"before it began: tests failed (exit 1)");
    terminal.until(b"tests passed, failing before");
    terminal.until(b"tests failed (exit 1), as before");
    terminal.until(b"deletes its copy)");
    assert!(!sandbox.work().join("made.txt").exists());
    terminal.keys(b"/keep 1\r");
    terminal.until(b"? Keep this file?");
    terminal.confirm(b"? Discard the other run of evaluation #1");
    terminal.confirm(b"(run #2 discarded: its copy is deleted)");
    terminal.keys(b"/quit\r");
    let written = String::from_utf8_lossy(&terminal.ended()).into_owned();
    assert!(!written.contains("synthetic-value"), "{written}");
    let read = |file: &str| std::fs::read_to_string(sandbox.work().join(file)).ok();
    assert_eq!(read("a.txt").as_deref(), Some("two\n"));
    assert_eq!(read(".env").as_deref(), Some("KEY=synthetic-value\n"));
    let shown = sandbox.run(&["eval", "show", "1"], &[]);
    assert!(shown.status.success(), "{}", stderr(&shown));
    let shown = stdout(&shown);
    assert_eq!(read("made.txt").as_deref(), Some("made\n"));
    for part in [
        "  before it began: tests failed (exit 1) (",
        "  #1 · Fake · Small · finished\n    tests passed, failing before (",
        " · changed 1 file, +1 -0 · worked ",
        "  #2 · Fake · Large · finished\n    tests failed (exit 1), as before (",
        " · changed no file · worked ",
        "\nChoice: kept #1 (Fake · Small)\n",
    ] {
        assert!(shown.contains(part), "{part:?} in {shown}");
    }
}
