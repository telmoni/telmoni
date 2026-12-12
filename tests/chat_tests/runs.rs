//! Runs in clones of their own: kept, discarded, stopped and reopened.

use super::*;

/// Git in `folder` with nobody's settings: whether it succeeded, and what
/// it printed.
fn git_in(folder: &std::path::Path, args: &[&str]) -> (bool, String) {
    let done = std::process::Command::new("/usr/bin/git")
        .args(args)
        .current_dir(folder)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    let printed = String::from_utf8_lossy(&done.stdout);
    (done.status.success(), printed.trim_end().to_owned())
}

/// A timed-out run saves the files left by shutdown and cannot accept a follow-up.
#[test]
fn a_timed_out_run_retires_its_worker_before_recording_the_clone() {
    let checkout = Checkout::new();
    checkout.write("tracked", "base");
    checkout.git(&["add", "tracked"]);
    checkout.git(&["commit", "--quiet", "-m", "base"]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("start"),
        chunk("partial"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
        shell("printf final >on-exit.txt"),
    ]);
    let (held, drawn, hints, record) = chat_running_with(
        &checkout,
        writer,
        vec![line("/run runner = start")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![then("(run #1 changed", || {
                vec![
                    line("/run 1 = more"),
                    line("/usage"),
                    line("/stop 1"),
                    Event::InputClosed,
                ]
            })],
            beside: vec![],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
        // Deliver the clock's event on the real prompt ID without a ten-minute wait.
        |event| match event {
            Incoming::Response {
                id,
                result: Ok(acp::Answer::Turn(_)),
            } => Incoming::Expired(id),
            event => event,
        },
    );
    held.unwrap();
    assert!(
        drawn.contains("failed (the agent did not finish its turn before the deadline"),
        "{drawn}"
    );
    assert!(
        drawn.contains("partial") && drawn.contains("added on-exit.txt"),
        "{drawn}"
    );
    assert!(
        hints.contains("run #1 has no agent now: it cannot be sent a message"),
        "{hints}"
    );
    assert!(
        hints.contains("runner, in runs: not counted: 1 turn that said nothing"),
        "{hints}"
    );
    assert!(!hints.contains("sends it back to work"), "{hints}");
    let rows = rows_of_runs(&record);
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows[1]["text"]
            .as_str()
            .unwrap()
            .contains("added on-exit.txt")
    );
    assert_ne!(rows[1]["runResult"], rows[0]["runBase"]);
}

// A run starts on a yes and works in a copy of the repository of its own,
// which begins as the folder is, with what no commit holds yet. Its turn is
// drawn whole once it ends, with what it changed there; and no file of the
// developer's has changed, nor anything of their Git.
#[test]
fn a_run_works_in_a_copy_of_its_own_and_its_turn_is_drawn_whole() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("gone.txt", "going\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    checkout.write("a.txt", "one\ntwo\n");
    checkout.write("new.txt", "new\n");
    let before = checkout.state();
    let files = |checkout: &Checkout| {
        ["a.txt", "new.txt", "made.txt", "gone.txt"].map(|path| checkout.read(path))
    };
    let untouched = files(&checkout);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("add a third line"),
        // Its copy begins as the folder is, with what no commit holds yet.
        shell(r#"test "$(/bin/cat a.txt)" = "$(printf 'one\ntwo')" || exit 21"#),
        shell(r#"test "$(/bin/cat new.txt)" = new || exit 22"#),
        chunk("adding it\n"),
        update(
            "tool_call",
            json!({ "toolCallId": "t1", "title": "Edit a.txt", "kind": "edit",
                "status": "completed", "content": [{ "type": "diff", "path": "a.txt",
                    "oldText": "one\ntwo\n", "newText": "one\ntwo\nthree\n" }] }),
        ),
        shell("printf 'one\\ntwo\\nthree\\n' >a.txt"),
        shell("printf 'made\\n' >made.txt"),
        shell("/bin/rm gone.txt"),
        chunk("done"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = add a third line")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![then("(run #1 changed 3 files in its copy", || {
                // What it did is in its copy, and nowhere of the developer's.
                assert_eq!(files(&checkout), untouched);
                assert_eq!(checkout.state(), before);
                vec![line("/runs")]
            })],
            beside: vec![
                typing(
                    "#1 · run · Runner · finished  add a third line\n",
                    "/diff 1",
                ),
                typing("/diff 1 <file> shows how one changed", "/diff 1 a.txt"),
                typing("  + three\n", "/diff 1 new.txt"),
                typing("did not change", "/quit"),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | adding it\n\
         \x20 | · Edit a.txt\n\
         \x20 | ± a.txt\n\
         \x20 |   + three\n\
         \x20 | done\n\
         (run #1 changed 3 files in its copy: changed a.txt, deleted gone.txt, added made.txt)\n"
    );
    assert_eq!(
        hints,
        format!(
            "Run by Runner\n\
             {REACH}\n\
             Task:\n\
             \x20 | add a third line\n\
             Start this run?\n\
             (run #1 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · working)\n\
             (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes the \
             copy; /run 1 = <message> sends it back to work)\n\
             Writer · Fake · idle  \n\
             #1 · run · Runner · finished  add a third line\n\
             Runner's run #1 (\"add a third line\") changed 3 files in its copy:\n\
             \x20 changed  a.txt  +1 -0\n\
             \x20 deleted  gone.txt  -1\n\
             \x20 added    made.txt  +1\n\
             /diff 1 <file> shows how one changed; /keep 1 puts them here, asking first.\n\
             In the copy of Runner's run #1 (\"add a third line\"):\n\
             ± a.txt\n\
             \x20 + three\n\
             (`new.txt` did not change in Runner's run #1 (\"add a third line\"))\n"
        )
    );
    assert_eq!(files(&checkout), untouched);
    assert_eq!(checkout.state(), before);

    // Its copy is beside the chat's record: the repository whole, on a
    // branch of the run's own at the developer's commit, with no way back
    // to where it was copied from, and its files as its agent left them.
    let tree = checkout.0.join("chats").join("one.runs").join("1");
    let tree = tree.join("tree");
    let git = |args: &[&str]| git_in(&tree, args);
    assert_eq!(
        git(&["symbolic-ref", "--short", "HEAD"]),
        (true, "telmoni/run-1".to_owned())
    );
    assert_eq!(
        git(&["rev-parse", "HEAD"]).1,
        checkout.git(&["rev-parse", "HEAD"]).trim_end()
    );
    assert_eq!(git(&["log", "--format=%s"]), (true, "first".to_owned()));
    assert_eq!(
        git(&["config", "--get", "remote.origin.url"]),
        (false, String::new())
    );
    assert_eq!(
        git(&["config", "--get", "user.email"]),
        (true, "run@telmoni.invalid".to_owned())
    );
    let there = |path: &str| std::fs::read_to_string(tree.join(path)).ok();
    assert_eq!(there("a.txt").as_deref(), Some("one\ntwo\nthree\n"));
    assert_eq!(there("new.txt").as_deref(), Some("new\n"));
    assert_eq!(there("made.txt").as_deref(), Some("made\n"));
    assert_eq!(there("gone.txt"), None);

    // The record holds its start, who it was by, and its turn whole with
    // what it changed: the snapshots it began as and ended as.
    let rows = rows_of_runs(&record);
    let id = |row: &serde_json::Value, key: &str| {
        let id = row[key].as_str().unwrap().to_owned();
        assert!(
            id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()),
            "{id}"
        );
        id
    };
    let (base, result) = (id(&rows[0], "runBase"), id(&rows[1], "runResult"));
    assert_ne!(base, result);
    assert_eq!(
        rows,
        [
            json!({ "run": 1, "runAgent": "runner", "runSigned": "Runner",
                "runTask": "add a third line", "runBase": base }),
            json!({ "run": 1, "runEnd": "finished", "runBy": "runner",
                "signed": "Runner · run #1", "runResult": result,
                "text": "Run task: add a third line\nfinished\nadding it\ndone\nIn its own \
                    copy of the repository it changed 3 files: changed a.txt, deleted \
                    gone.txt, added made.txt. None of that is in the developer's folder \
                    unless they keep it." }),
        ]
    );
}

// Keeping a run's work puts it in the developer's files only on a yes,
// merged with what they changed since it began. `/undo` takes it back and
// `/redo` puts it there again, and the writer is told with its next
// message; nothing of the developer's Git changes.
#[test]
fn a_runs_work_is_kept_on_a_yes_merged_with_what_changed_since() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("b.txt", "b\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let before = checkout.state();
    let got = checkout.0.join("next");
    let files =
        |checkout: &Checkout| ["a.txt", "b.txt", "made.txt"].map(|path| checkout.read(path));
    let held_as = |a: &str, made: Option<&str>| {
        [
            Some(a.to_owned()),
            Some("b\nmine\n".to_owned()),
            made.map(str::to_owned),
        ]
    };

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("add two"),
        shell("printf 'one\\ntwo\\n' >a.txt"),
        shell("printf 'made\\n' >made.txt"),
        chunk("added"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.extend([
        keeping(&got),
        chunk("noted"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    // Yes to the run, no to keeping it, then yes to keeping it, to the
    // undo and to the redo.
    let mut answers = ["yes", "no", "yes", "yes", "yes"].into_iter();
    let mut answer = |asked: &str| (asked == "yes or no? ").then(|| answers.next().unwrap());
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = add two")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                then("(run #1 changed 2 files in its copy", || {
                    // The developer goes on in their own files meanwhile.
                    checkout.write("b.txt", "b\nmine\n");
                    vec![line("/keep 1")]
                }),
                then("(nothing was kept: every file is as it was)", || {
                    assert_eq!(files(&checkout), held_as("one\n", None));
                    vec![line("/keep 1")]
                }),
                then("noted", || vec![Event::InputClosed]),
            ],
            beside: vec![
                then("(/undo takes that back", || {
                    assert_eq!(files(&checkout), held_as("one\ntwo\n", Some("made\n")));
                    vec![line("/changes")]
                }),
                typing("/undo puts", "/undo"),
                then("(/redo takes that back", || {
                    assert_eq!(files(&checkout), held_as("one\n", None));
                    vec![line("/redo")]
                }),
                then(
                    "(each agent is told when it is next sent a message)",
                    || {
                        assert_eq!(files(&checkout), held_as("one\ntwo\n", Some("made\n")));
                        vec![line("/runs")]
                    },
                ),
                typing("finished, kept  add two\n", "next"),
            ],
            answer: &mut answer,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(files(&checkout), held_as("one\ntwo\n", Some("made\n")));
    // Their commit, their branches and what they have staged are as they were.
    assert_eq!(checkout.state()[1..], before[1..]);
    const KEPT: &str = "The developer kept the work of Runner's run #1 (\"add two\") in the \
        files here, changing 2 files: a.txt, made.txt";
    const UNDONE: &str = "The developer undid Runner's run #1 (\"add two\") in the files, \
        putting 2 files back as before it: a.txt, made.txt";
    const REDONE: &str = "The developer took back the undo of Runner's run #1 (\"add two\"), \
        leaving 2 files as before that undo: a.txt, made.txt";
    let (told, end) = drawn.split_once("(Fake was sent ").unwrap();
    assert_eq!(
        told,
        format!(
            "Fake 1.0\n\
             [Runner · run #1 · finished]\n\
             \x20 | added\n\
             (run #1 changed 2 files in its copy: changed a.txt, added made.txt)\n\
             (Files here changed outside any agent's turn, by the developer or a program of \
             theirs: changed b.txt)\n\
             (nothing was kept: every file is as it was)\n\
             ({KEPT})\n({UNDONE})\n({REDONE})\n"
        )
    );
    assert!(
        end.ends_with(" characters to catch it up)\nnoted\n"),
        "{end}"
    );
    let preview = "To keep what Runner's run #1 (\"add two\") changed:\n\
        \x20 a.txt  is changed (+1 -0)\n\
        \x20 made.txt  is added (+1)\n\
        The files here have changed since it began: its changes are merged with them.\n\
        ? Keep these 2 files? yes changes them here; no leaves every file as it is\n";
    assert_eq!(
        hints.split_once("Start this run?\n").unwrap().1,
        format!(
            "(run #1 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · working)\n\
             (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes the \
             copy; /run 1 = <message> sends it back to work)\n\
             {preview}{preview}\
             (/undo takes that back; each agent is told when it is next sent a message)\n\
             Keeping Runner's run #1 (\"add two\") changed 2 files:\n\
             \x20 changed  a.txt  +1 -0\n\
             \x20 added    made.txt  +1\n\
             /changes <file> shows how one changed; /undo puts those files back.\n\
             To put back what Runner's run #1 (\"add two\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             \x20 made.txt  is deleted\n\
             ? Put these 2 files back? yes does; no leaves every file as it is\n\
             (/redo takes that back; each agent is told when it is next sent a message)\n\
             To take back the undo of Runner's run #1 (\"add two\"):\n\
             \x20 a.txt  goes back to how it was\n\
             \x20 made.txt  comes back\n\
             ? Take that back in these 2 files? yes does; no leaves every file as it is\n\
             (each agent is told when it is next sent a message)\n\
             Writer · Fake · idle  \n\
             #1 · run · Runner · finished, kept  add two\n"
        )
    );
    // The writer is told what it missed, in order, with the message.
    let sent = kept(&got);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(
        sent[0].contains(&format!(
            "- Runner · run #1 answered, in full:\nRun task: add two\nfinished\nadded\nIn its \
             own copy of the repository it changed 2 files: changed a.txt, added made.txt. None \
             of that is in the developer's folder unless they keep it.\n\
             - Files here changed outside any agent's turn, by the developer or a program of \
             theirs: changed b.txt\n\
             - {KEPT}\n- {UNDONE}\n- {REDONE}\n"
        )),
        "{}",
        sent[0]
    );
    assert_eq!(sent[1], "next");
    // The keeping is on record with the files either side of it: as they
    // were shown, with the developer's own change, and as it left them.
    let rows = lines_of_record(&record);
    let outside = rows.iter().find(|row| {
        row["told"]
            .as_str()
            .is_some_and(|told| told.starts_with("Files here changed"))
    });
    let was = outside.unwrap()["snapshot"].as_str().unwrap().to_owned();
    let keep = rows.iter().find(|row| row.get("keep").is_some()).unwrap();
    let after = keep["snapshot"].as_str().unwrap().to_owned();
    assert_ne!(was, after);
    assert_eq!(
        *keep,
        json!({ "keep": 1, "signed": "Runner", "asked": "add two", "was": was,
            "snapshot": after, "told": KEPT })
    );
}

// A run's work that does not go together with what the developer's files
// have become is shown with both sides, and nothing is changed. The run is
// sent back to work in the session it has, and is not kept while it works;
// once the files go together, keeping it asks as it always does.
#[test]
fn a_runs_work_that_conflicts_is_shown_and_changes_nothing() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let release = checkout.0.join("release");
    support::fifo(&release);
    let files = |checkout: &Checkout| ["a.txt", "b.txt"].map(|path| checkout.read(path));

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("say uno"),
        shell("printf 'uno\\n' >a.txt"),
        chunk("said"),
        done(3, "end_turn"),
        // Sent back, it is the session it was, with its files as it left them.
        prompt("and add b.txt"),
        shell(r#"test "$(/bin/cat a.txt)" = uno || exit 23"#),
        shell("printf 'bee\\n' >b.txt"),
        shell(&format!("read -r go <'{}'", release.display())),
        chunk("added"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = say uno")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                then("(run #1 changed 1 file in its copy", || {
                    checkout.write("a.txt", "eins\n");
                    vec![line("/keep 1")]
                }),
                then("(run #1 changed 2 files in its copy", || {
                    vec![line("/keep 1")]
                }),
                then("(The developer kept the work of", || {
                    vec![Event::InputClosed]
                }),
            ],
            beside: vec![
                then("Nothing was changed.", || {
                    assert_eq!(files(&checkout), [Some("eins\n".to_owned()), None]);
                    // The developer takes their own change back.
                    checkout.write("a.txt", "one\n");
                    vec![line("/run 1 = and add b.txt")]
                }),
                typing("(run #1 · Runner · sent back to work)", "/keep 1"),
                typing("(run #1 is still at work", "/diff 1"),
                then("/diff 1 <file> shows how one changed", || {
                    std::fs::write(&release, "go\n").unwrap();
                    Vec::new()
                }),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        files(&checkout),
        [Some("uno\n".to_owned()), Some("bee\n".to_owned())]
    );
    const OUTSIDE: &str = "Files here changed outside any agent's turn, by the developer or a \
        program of theirs: changed a.txt";
    const KEPT: &str = "The developer kept the work of Runner's run #1 (\"say uno\") in the \
        files here, changing 2 files: a.txt, b.txt";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             [Runner · run #1 · finished]\n\
             \x20 | said\n\
             (run #1 changed 1 file in its copy: changed a.txt)\n\
             ({OUTSIDE})\n\
             [Runner · run #1 · finished]\n\
             \x20 | added\n\
             (run #1 changed 2 files in its copy: changed a.txt, added b.txt)\n\
             ({OUTSIDE})\n\
             ({KEPT})\n"
        )
    );
    let commands = "(/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 \
        deletes the copy; /run 1 = <message> sends it back to work)\n";
    assert_eq!(
        hints.split_once("Start this run?\n").unwrap().1,
        format!(
            "(run #1 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · working)\n\
             {commands}\
             What Runner's run #1 (\"say uno\") changed does not go together with what the \
             files here have become since it began, in 1 file:\n\
             \x20 a.txt\n\
             \x20   <<<<<<< yours\n\
             \x20   eins\n\
             \x20   =======\n\
             \x20   uno\n\
             \x20   >>>>>>> run-1\n\
             Nothing was changed. `yours` is the files here; /diff 1 <file> shows the run's \
             side. Change the files here, or send it back with /run 1 = <message>, then /keep \
             1 again.\n\
             (run #1 · Runner · sent back to work)\n\
             (run #1 is still at work: wait for it, or /stop 1)\n\
             Runner's run #1 (\"say uno\") changed 1 file in its copy, as its last turn left \
             them:\n\
             \x20 changed  a.txt  +1 -1\n\
             /diff 1 <file> shows how one changed; /keep 1 puts them here, asking first.\n\
             {commands}\
             To keep what Runner's run #1 (\"say uno\") changed:\n\
             \x20 a.txt  is changed (+1 -1)\n\
             \x20 b.txt  is added (+1)\n\
             ? Keep these 2 files? yes changes them here; no leaves every file as it is\n\
             (/undo takes that back; each agent is told when it is next sent a message)\n"
        )
    );
    // The record has each turn of the run with its files then, the message
    // it was sent back with, and the keeping: from the files as they began.
    let rows = rows_of_runs(&record);
    let id = |row: usize, key: &str| rows[row][key].as_str().unwrap().to_owned();
    let (base, first, second) = (id(0, "runBase"), id(1, "runResult"), id(3, "runResult"));
    assert!(base != first && first != second && base != second);
    let ended = |result: &str, said: &str, changed: &str| {
        json!({ "run": 1, "runEnd": "finished", "runBy": "runner", "signed": "Runner · run #1",
            "runResult": result,
            "text": format!("Run task: say uno\nfinished\n{said}\nIn its own copy of the \
                repository it changed {changed}. None of that is in the developer's folder \
                unless they keep it.") })
    };
    assert_eq!(
        rows,
        [
            json!({ "run": 1, "runAgent": "runner", "runSigned": "Runner",
                "runTask": "say uno", "runBase": base }),
            ended(&first, "said", "1 file: changed a.txt"),
            json!({ "run": 1, "runSent": "and add b.txt", "told": "The developer sent run #1 \
                (Runner) back to work with: and add b.txt" }),
            ended(&second, "added", "2 files: changed a.txt, added b.txt"),
            json!({ "keep": 1, "signed": "Runner", "asked": "say uno", "was": base,
                "snapshot": second, "told": KEPT }),
        ]
    );
}

// A run started during a turn begins from the files as they were before
// that turn began. Its permission requests and the writer's are shown one
// at a time, the oldest first, and a line answers the one that is shown:
// never one still waiting behind it.
#[test]
fn a_runs_permission_requests_and_the_writers_are_answered_one_at_a_time() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let (release, after) = (checkout.0.join("release"), checkout.0.join("after"));
    support::fifo(&release);
    support::fifo(&after);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("build"),
        // What the writer's turn has done is not in its copy.
        shell("test ! -e w.txt || exit 24"),
        permission("r5", "make"),
        answered("r5", "selected", Some("allow")),
        chunk("built\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.extend([
        prompt("go"),
        shell("printf 'w\\n' >w.txt"),
        chunk("on it\n"),
        shell(&format!("read -r go <'{}'", release.display())),
        permission("p7", "rm x"),
        chunk("then\n"),
        answered("p7", "selected", Some("reject")),
        shell(&format!("read -r go <'{}'", after.display())),
        chunk("ok\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let go = |fifo: &std::path::Path| {
        std::fs::write(fifo, "go\n").unwrap();
        Vec::new()
    };
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("go")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                typing("on it\n", "/run runner = build"),
                // The writer's request came while the run's was shown.
                typing("then\n", "1"),
                then("(run #1 changed no file in its copy)\n", || go(&after)),
                then("ok\n", || vec![Event::InputClosed]),
            ],
            beside: vec![
                typing("? run #1 · Runner: make\n", "/runs"),
                then("#1 · run · Runner · needs permission  build\n", || {
                    go(&release)
                }),
                typing("? rm x\n", "3"),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    // The run's turn is drawn whole between the writer's lines, which then
    // go on under its name.
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         on it\n\
         then\n\
         [Runner · run #1 · finished]\n\
         \x20 | built\n\
         (run #1 changed no file in its copy)\n\
         [Writer · Fake]\n\
         ok\n"
    );
    let options = "  1) Allow   2) Always allow   3) Reject\n";
    assert_eq!(
        hints.split_once("Start this run?\n").unwrap().1,
        format!(
            "(run #1 · Runner · starting, from the files as they were before this turn began)\n\
             (run #1 · Runner · working)\n\
             ? run #1 · Runner: make\n\
             {options}\
             Writer · Fake · working  go\n\
             #1 · run · Runner · needs permission  build\n\
             ? rm x\n\
             {options}\
             (this turn changed 1 file; /changes shows it and /undo puts it back)\n"
        )
    );
    assert_eq!(checkout.read("w.txt").as_deref(), Some("w\n"));
    // It began from the snapshot taken before the writer's turn, and ended
    // with its files as they were.
    let rows = lines_of_record(&record);
    let asked = rows.iter().find(|row| row["by"] == "developer").unwrap();
    let before = asked["snapshot"].as_str().unwrap();
    assert_eq!(
        rows_of_runs(&record),
        [
            json!({ "run": 1, "runAgent": "runner", "runSigned": "Runner", "runTask": "build",
                "runBase": before }),
            json!({ "run": 1, "runEnd": "finished", "runBy": "runner",
                "signed": "Runner · run #1", "runResult": before,
                "text": "Run task: build\nfinished\nbuilt\nIt changed no file in its own copy \
                    of the repository." }),
        ]
    );
}

// `/stop` stops the run it names, which is drawn as it left its copy, and
// leaves the others at work: one whose turn has ended is sent back to work
// in the session it has. A run with no agent left is sent nothing.
#[test]
fn a_run_stopped_leaves_its_copy_and_the_others_at_work() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let spun = checkout.0.join("spun");
    support::fifo(&spun);

    let mut first = opening_as("Runner", json!(null));
    first.extend([
        prompt("spin"),
        shell("printf 'half\\n' >half.txt"),
        shell(&format!("printf 'x\\n' >'{}'", spun.display())),
        // It never ends its turn: only being stopped ends it.
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Runner", json!(null));
    second.extend([
        prompt("two"),
        chunk("did two\n"),
        done(3, "end_turn"),
        prompt("and more"),
        chunk("more\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = spin")],
        Running {
            runs: vec![first, second],
            models: &[],
            drawn: vec![
                typing("(run #2 changed no file in its copy)\n", "/stop 1"),
                then(
                    "(run #1 changed 1 file in its copy: added half.txt)\n",
                    || {
                        vec![
                            line("/stop 1"),
                            line("/run 1 = more"),
                            line("/run 2 = and more"),
                        ]
                    },
                ),
                // Its turn over, its agent can be stopped too.
                typing("  | more\n", "/stop 2"),
            ],
            beside: vec![
                then("(run #1 · Runner · working)\n", || {
                    // Its agent has begun on its copy before another is asked for.
                    assert_eq!(std::fs::read_to_string(&spun).unwrap(), "x\n");
                    vec![line("/run runner = two")]
                }),
                then("(run #2 has no agent now", || {
                    vec![line("/run 2 = again"), line("/runs"), Event::InputClosed]
                }),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(checkout.read("half.txt"), None);
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #2 · finished]\n\
         \x20 | did two\n\
         (run #2 changed no file in its copy)\n\
         [Runner · run #1 · stopped]\n\
         (run #1 changed 1 file in its copy: added half.txt)\n\
         [Runner · run #2 · finished]\n\
         \x20 | more\n\
         (run #2 changed no file in its copy)\n"
    );
    let asked = |task: &str, id: usize| {
        format!(
            "Run by Runner\n{REACH}\nTask:\n  | {task}\nStart this run?\n\
             (run #{id} · Runner · starting, from the files as they are now)\n\
             (run #{id} · Runner · working)\n"
        )
    };
    assert_eq!(
        hints,
        format!(
            "{}{}\
             (stopping run 1)\n\
             (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes the \
             copy)\n\
             (no active review or run with that number; /runs lists them)\n\
             (run #1 has no agent now: it cannot be sent a message)\n\
             (run #2 · Runner · sent back to work)\n\
             (stopping run 2)\n\
             (run #2 has no agent now: its copy stays until /discard 2)\n\
             (run #2 has no agent now: it cannot be sent a message)\n\
             Writer · Fake · idle  \n\
             #1 · run · Runner · stopped  spin\n\
             #2 · run · Runner · finished  two\n",
            asked("spin", 1),
            asked("two", 2),
        )
    );
    let rows = rows_of_runs(&record);
    let base = rows[0]["runBase"].as_str().unwrap().to_owned();
    let half = rows[3]["runResult"].as_str().unwrap().to_owned();
    assert_ne!(base, half);
    let start = |id: usize, task: &str| {
        json!({ "run": id, "runAgent": "runner", "runSigned": "Runner", "runTask": task,
            "runBase": base })
    };
    let ended = |said: &str| {
        json!({ "run": 2, "runEnd": "finished", "runBy": "runner", "signed": "Runner · run #2",
            "runResult": base, "text": format!("Run task: two\nfinished\n{said}\nIt changed \
                no file in its own copy of the repository.") })
    };
    assert_eq!(
        rows,
        [
            start(1, "spin"),
            start(2, "two"),
            ended("did two"),
            json!({ "run": 1, "runEnd": "stopped", "runBy": "runner", "signed": "Runner · run #1",
                "runResult": half, "text": "Run task: spin\nstopped\nIn its own copy of the \
                    repository it changed 1 file: added half.txt. None of that is in the \
                    developer's folder unless they keep it." }),
            json!({ "run": 2, "runSent": "and more", "told": "The developer sent run #2 \
                (Runner) back to work with: and more" }),
            ended("more"),
        ]
    );
}

// A run named by a model works on that model: its agent is put on it and
// says so before it is sent its task. One whose agent does not take that
// model is not sent its task, and fails saying why.
#[test]
fn a_run_works_on_the_model_named_and_never_on_another() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let prompted = checkout.0.join("prompted");
    // Any message after its last answer would be its task.
    let never_prompted = || {
        shell(&format!(
            "IFS= read -r line && printf '%s\\n' \"$line\" >>'{}'",
            prompted.display()
        ))
    };
    let set_large = || {
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""configId":"model""#,
            r#""value":"large""#,
        ])
    };
    let options = |current: &str| json!({ "configOptions": offering(current, &MODELS) });
    let answer = |id: u64, result: serde_json::Value| {
        Step::Send(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    };

    let mut put_on = opening_as("Runner", offering("small", &MODELS));
    put_on.extend([
        set_large(),
        answer(3, options("large")),
        expect_all(&[r#""method":"session/prompt""#, r#""text":"big""#]),
        chunk("big done"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut kept_small = opening_as("Runner", offering("small", &MODELS));
    kept_small.extend([set_large(), answer(3, options("small")), never_prompted()]);
    let mut no_choice = opening_as("Runner", json!(null));
    no_choice.push(never_prompted());
    let mut not_offered = opening_as("Runner", offering("small", &MODELS[..1]));
    not_offered.push(never_prompted());

    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run large = big")],
        Running {
            runs: vec![put_on, kept_small, no_choice, not_offered],
            models: &MODELS,
            drawn: vec![
                typing(
                    "(run #1 changed no file in its copy)\n",
                    "/run large = kept",
                ),
                typing(
                    "(run #2 changed no file in its copy)\n",
                    "/run large = none",
                ),
                typing(
                    "(run #3 changed no file in its copy)\n",
                    "/run large = other",
                ),
                then("(run #4 changed no file in its copy)\n", || {
                    vec![line("/runs"), Event::InputClosed]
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
        !prompted.exists(),
        "{:?}",
        std::fs::read_to_string(&prompted)
    );
    const KEPT: &str = "failed (its agent kept the model Small)";
    const NONE: &str = "failed (its agent offers no choice of model)";
    const OTHER: &str = "failed (its agent offers no model `large`)";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             [Runner · Large · run #1 · finished]\n\
             \x20 | big done\n\
             (run #1 changed no file in its copy)\n\
             [Runner · run #2 · {KEPT}]\n\
             (run #2 changed no file in its copy)\n\
             [Runner · run #3 · {NONE}]\n\
             (run #3 changed no file in its copy)\n\
             [Runner · run #4 · {OTHER}]\n\
             (run #4 changed no file in its copy)\n"
        )
    );
    // It is shown for a yes with the model's name, and said to be at work
    // on it only once its agent has said so.
    let asked = |task: &str, id: usize| {
        format!(
            "Run by Runner · Large\n{REACH}\nTask:\n  | {task}\nStart this run?\n\
             (run #{id} · Runner · starting, from the files as they are now)\n"
        )
    };
    assert_eq!(
        hints,
        format!(
            "(asking your other agents what they offer)\n\
             {}(run #1 · Runner · Large · working)\n{}{}{}\
             Writer · Fake · idle  \n\
             #1 · run · Runner · Large · finished  big\n\
             #2 · run · Runner · {KEPT}  kept\n\
             #3 · run · Runner · {NONE}  none\n\
             #4 · run · Runner · {OTHER}  other\n",
            asked("big", 1),
            asked("kept", 2),
            asked("none", 3),
            asked("other", 4),
        )
    );
    let rows = rows_of_runs(&record);
    let base = rows[0]["runBase"].as_str().unwrap().to_owned();
    let start = |id: usize, task: &str| {
        json!({ "run": id, "runAgent": "runner", "runSigned": "Runner", "runModel": "large",
            "runTask": task, "runBase": base })
    };
    let failed = |id: usize, task: &str, why: &str| {
        json!({ "run": id, "runEnd": why, "runBy": "runner", "signed": format!("Runner · run \
            #{id}"), "runResult": base, "text": format!("Run task: {task}\n{why}\nIt changed no \
            file in its own copy of the repository.") })
    };
    assert_eq!(
        rows,
        [
            start(1, "big"),
            json!({ "run": 1, "runSigned": "Runner · Large" }),
            json!({ "run": 1, "runEnd": "finished", "runBy": "runner",
                "signed": "Runner · Large · run #1", "runResult": base,
                "text": "Run task: big\nfinished\nbig done\nIt changed no file in its own copy \
                    of the repository." }),
            start(2, "kept"),
            failed(2, "kept", KEPT),
            start(3, "none"),
            failed(3, "none", NONE),
            start(4, "other"),
            failed(4, "other", OTHER),
        ]
    );
}

// Discarding a run deletes its copy on a yes, its agent ended first: one at
// work is stopped, and a folder it closed to its owner is deleted too. A
// run discarded is listed so, and nothing more is done with it.
#[test]
fn a_run_discarded_on_a_yes_is_stopped_and_its_copy_deleted() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let (spun, ended) = (checkout.0.join("spun"), checkout.0.join("ended"));
    support::fifo(&spun);
    let home = |id: &str| checkout.0.join("chats").join("one.runs").join(id);

    let mut first = opening_as("Runner", json!(null));
    first.extend([
        prompt("one"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Runner", json!(null));
    second.extend([
        prompt("two"),
        shell("/bin/mkdir -p locked/in && printf 'x\\n' >locked/in/f"),
        shell("/bin/chmod 0500 locked/in locked"),
        shell(&format!("printf 'x\\n' >'{}'", spun.display())),
        Step::UntilInputCloses,
        shell(&format!("printf 'ended\\n' >'{}'", ended.display())),
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    // Yes to the first run, no then yes to discarding it, and yes to the
    // second run and to discarding it.
    let mut answers = ["yes", "no", "yes", "yes", "yes"].into_iter();
    let mut answer = |asked: &str| (asked == "yes or no? ").then(|| answers.next().unwrap());
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = one")],
        Running {
            runs: vec![first, second],
            models: &[],
            drawn: vec![
                typing("(run #1 changed 1 file in its copy", "/discard 1"),
                typing("(run #1 was not discarded)\n", "/discard 1"),
                then("(run #1 discarded: its copy is deleted)\n", || {
                    assert!(!home("1").exists());
                    [
                        "/diff 1",
                        "/keep 1",
                        "/run 1 = more",
                        "/discard 1",
                        "/run runner = two",
                    ]
                    .map(line)
                    .into()
                }),
                then("(run #2 discarded: its copy is deleted)\n", || {
                    // Its agent had ended before a file of its copy went.
                    assert!(ended.exists());
                    assert!(!home("2").exists());
                    vec![line("/runs"), Event::InputClosed]
                }),
            ],
            beside: vec![then("(run #2 · Runner · working)\n", || {
                assert_eq!(std::fs::read_to_string(&spun).unwrap(), "x\n");
                vec![line("/discard 2")]
            })],
            answer: &mut answer,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(checkout.read("made.txt"), None);
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | made\n\
         (run #1 changed 1 file in its copy: added made.txt)\n\
         (run #1 was not discarded)\n\
         (run #1 discarded: its copy is deleted)\n\
         (run #2 discarded: its copy is deleted)\n"
    );
    let asked = |task: &str, id: usize| {
        format!(
            "Run by Runner\n{REACH}\nTask:\n  | {task}\nStart this run?\n\
             (run #{id} · Runner · starting, from the files as they are now)\n\
             (run #{id} · Runner · working)\n"
        )
    };
    let discard = "? Discard Runner's run #1 (\"one\")? yes ends its agent, then deletes its copy \
        (nothing of it was kept here); no leaves it\n";
    let gone = "(run #1 was discarded: its copy is deleted)\n";
    assert_eq!(
        hints,
        format!(
            "{}\
             (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes the \
             copy; /run 1 = <message> sends it back to work)\n\
             {discard}{discard}{gone}{gone}\
             (run #1 was discarded)\n\
             {gone}{}\
             ? Discard Runner's run #2 (\"two\")? yes stops it, then deletes its copy (nothing of \
             it was kept here); no leaves it\n\
             Writer · Fake · idle  \n\
             #1 · run · Runner · discarded  one\n\
             #2 · run · Runner · discarded  two\n",
            asked("one", 1),
            asked("two", 2),
        )
    );
    // A run discarded at work has no end on record: it was discarded.
    let rows = rows_of_runs(&record);
    let base = rows[0]["runBase"].as_str().unwrap().to_owned();
    let result = rows[1]["runResult"].as_str().unwrap().to_owned();
    assert_ne!(base, result);
    assert_eq!(
        rows,
        [
            json!({ "run": 1, "runAgent": "runner", "runSigned": "Runner", "runTask": "one",
                "runBase": base }),
            json!({ "run": 1, "runEnd": "finished", "runBy": "runner", "signed": "Runner · run #1",
                "runResult": result, "text": "Run task: one\nfinished\nmade\nIn its own copy of \
                    the repository it changed 1 file: added made.txt. None of that is in the \
                    developer's folder unless they keep it." }),
            json!({ "discard": 1 }),
            json!({ "run": 2, "runAgent": "runner", "runSigned": "Runner", "runTask": "two",
                "runBase": base }),
            json!({ "discard": 2 }),
        ]
    );
}

// A chat told to end while a run is at work asks whether to wait for it or
// stop it: stopped, it is drawn as it left its copy; waited for, it is
// drawn as it ended. The chat ends after either.
#[test]
fn quitting_with_a_run_at_work_waits_for_it_or_stops_it() {
    for answer in ["stop", "wait"] {
        let checkout = Checkout::new();
        checkout.write("a.txt", "one\n");
        checkout.git(&["add", "."]);
        checkout.git(&["commit", "--quiet", "-m", "first"]);
        let (spun, release) = (checkout.0.join("spun"), checkout.0.join("release"));
        support::fifo(&spun);
        support::fifo(&release);
        let mut runner = opening_as("Runner", json!(null));
        runner.extend([
            prompt("spin"),
            shell("printf 'half\\n' >half.txt"),
            shell(&format!("printf 'x\\n' >'{}'", spun.display())),
        ]);
        // Waited for, it ends its turn once let go; stopped, it never does.
        if answer == "wait" {
            runner.extend([
                shell(&format!("read -r go <'{}'", release.display())),
                chunk("whole"),
                done(3, "end_turn"),
            ]);
        }
        runner.push(Step::UntilInputCloses);
        let mut writer = opening();
        writer.push(Step::UntilInputCloses);
        let mut answering = |asked: &str| match asked {
            "yes or no? " => Some("yes"),
            "wait or stop? " => Some(answer),
            _ => None,
        };
        let (held, drawn, hints, record) = chat_running(
            &checkout,
            writer,
            vec![line("/run runner = spin")],
            Running {
                runs: vec![runner],
                models: &[],
                drawn: Vec::new(),
                beside: vec![
                    then("(run #1 · Runner · working)\n", || {
                        assert_eq!(std::fs::read_to_string(&spun).unwrap(), "x\n");
                        vec![line("/quit")]
                    }),
                    then("(the chat ends after run #1)\n", || {
                        std::fs::write(&release, "go\n").unwrap();
                        Vec::new()
                    }),
                ]
                .into_iter()
                .take(if answer == "wait" { 2 } else { 1 })
                .collect(),
                answer: &mut answering,
                settle: Duration::ZERO,
                recorded: true,
                asked: None,
                board: None,
            },
        );
        held.unwrap();
        let (ended, said, how, back) = match answer {
            "stop" => ("stopped", "", "(stopping run #1; the chat ends after)", ""),
            _ => (
                "finished",
                "whole\n",
                "(the chat ends after run #1)",
                "; /run 1 = <message> sends it back to work",
            ),
        };
        let quoted = said.lines().map(|line| format!("  | {line}\n"));
        assert_eq!(
            drawn,
            format!(
                "Fake 1.0\n\
                 [Runner · run #1 · {ended}]\n\
                 {}\
                 (run #1 changed 1 file in its copy: added half.txt)\n",
                quoted.collect::<String>()
            )
        );
        assert_eq!(
            hints,
            format!(
                "Run by Runner\n{REACH}\nTask:\n  | spin\nStart this run?\n\
                 (run #1 · Runner · starting, from the files as they are now)\n\
                 (run #1 · Runner · working)\n\
                 ? Still going: run #1. wait ends the chat when that has finished; stop stops it \
                 first\n\
                 {how}\n\
                 (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 deletes \
                 the copy{back})\n"
            )
        );
        let rows = rows_of_runs(&record);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[1]["runEnd"], ended);
        assert_eq!(
            rows[1]["text"],
            format!(
                "Run task: spin\n{ended}\n{said}In its own copy of the repository it changed 1 \
                 file: added half.txt. None of that is in the developer's folder unless they \
                 keep it."
            )
        );
    }
}

// A chat reopened has each run under its number, as its record left it: one
// at work when the chat ended is interrupted, and its copy is read as it
// was left. Its work can be kept and its copy discarded, and a new run
// takes the next number.
#[test]
fn a_reopened_chat_keeps_its_runs_and_numbers_the_next_after_them() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let spun = checkout.0.join("spun");
    support::fifo(&spun);

    let mut first = opening_as("Runner", json!(null));
    first.extend([
        prompt("one"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut second = opening_as("Runner", json!(null));
    second.extend([
        prompt("two"),
        shell("printf 'half\\n' >half.txt"),
        shell(&format!("printf 'x\\n' >'{}'", spun.display())),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, _, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = one")],
        Running {
            runs: vec![first, second],
            models: &[],
            drawn: vec![typing(
                "(run #1 changed 1 file in its copy",
                "/run runner = two",
            )],
            beside: vec![then("(run #2 · Runner · working)\n", || {
                assert_eq!(std::fs::read_to_string(&spun).unwrap(), "x\n");
                vec![Event::Interrupt]
            })],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();

    let mut third = opening_as("Runner", json!(null));
    third.extend([
        prompt("three"),
        chunk("three done"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/runs")],
        Running {
            runs: vec![third],
            models: &[],
            drawn: vec![
                typing(
                    "(run #2 discarded: its copy is deleted)\n",
                    "/run runner = three",
                ),
                then("(run #3 changed no file in its copy)\n", || {
                    vec![line("/runs"), Event::InputClosed]
                }),
            ],
            beside: vec![
                // Read before anything else of the chat's files is.
                typing("#2 · run · Runner · interrupted  two\n", "/diff 1"),
                typing("/diff 1 <file> shows how one changed", "/diff 2"),
                typing("/diff 2 <file> shows how one changed", "/keep 1"),
                typing("(/undo takes that back", "/discard 2"),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(checkout.read("made.txt").as_deref(), Some("made\n"));
    assert_eq!(checkout.read("half.txt"), None);
    let runs = checkout.0.join("chats").join("one.runs");
    assert!(!runs.join("2").exists());
    assert!(runs.join("3").join("tree").is_dir());
    const KEPT: &str = "The developer kept the work of Runner's run #1 (\"one\") in the files \
        here, changing 1 file: made.txt";
    const ENDED: &str = "Run task: one\nfinished\nmade\nIn its own copy of the repository it \
        changed 1 file: added made.txt. None of that is in the developer's folder unless they \
        keep it.";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             (reopened: 1 turns before this; the last 1 follow)\n\
             [Runner · run #1]\n\
             {ENDED}\n\
             (the agent has not seen these: they go with your next message, shown first)\n\
             ({KEPT})\n\
             (run #2 discarded: its copy is deleted)\n\
             [Runner · run #3 · finished]\n\
             \x20 | three done\n\
             (run #3 changed no file in its copy)\n"
        )
    );
    assert_eq!(
        hints,
        format!(
            "Writer · Fake · idle  \n\
             #1 · run · Runner · finished  one\n\
             #2 · run · Runner · interrupted  two\n\
             Runner's run #1 (\"one\") changed 1 file in its copy:\n\
             \x20 added    made.txt  +1\n\
             /diff 1 <file> shows how one changed; /keep 1 puts them here, asking first.\n\
             Runner's run #2 (\"two\") changed 1 file in its copy:\n\
             \x20 added    half.txt  +1\n\
             /diff 2 <file> shows how one changed; /keep 2 puts them here, asking first.\n\
             To keep what Runner's run #1 (\"one\") changed:\n\
             \x20 made.txt  is added (+1)\n\
             ? Keep this file? yes changes them here; no leaves every file as it is\n\
             (/undo takes that back; each agent is told when it is next sent a message)\n\
             ? Discard Runner's run #2 (\"two\")? yes deletes its copy (nothing of it was kept \
             here); no leaves it\n\
             Run by Runner\n{REACH}\nTask:\n  | three\nStart this run?\n\
             (run #3 · Runner · starting, from the files as they are now)\n\
             (run #3 · Runner · working)\n\
             Writer · Fake · idle  \n\
             #1 · run · Runner · finished, kept  one\n\
             #2 · run · Runner · discarded  two\n\
             #3 · run · Runner · finished  three\n"
        )
    );
    // What the run cut short had done is read from its copy once asked,
    // and kept on record.
    let rows = rows_of_runs(&record);
    let id = |row: usize, key: &str| rows[row][key].as_str().unwrap().to_owned();
    let (base, made, half) = (id(0, "runBase"), id(1, "runResult"), id(3, "runResult"));
    assert!(base != made && made != half && base != half);
    let start = |id: usize, task: &str, base: &str| {
        json!({ "run": id, "runAgent": "runner", "runSigned": "Runner", "runTask": task,
            "runBase": base })
    };
    assert_eq!(
        rows,
        [
            start(1, "one", &base),
            json!({ "run": 1, "runEnd": "finished", "runBy": "runner", "signed": "Runner · run #1",
                "runResult": made, "text": ENDED }),
            start(2, "two", &base),
            json!({ "run": 2, "runResult": half }),
            json!({ "keep": 1, "signed": "Runner", "asked": "one", "was": base,
                "snapshot": made, "told": KEPT }),
            json!({ "discard": 2 }),
            // It begins from the files with the first run's work kept.
            start(3, "three", &made),
            json!({ "run": 3, "runEnd": "finished", "runBy": "runner", "signed": "Runner · run #3",
                "runResult": made, "text": "Run task: three\nfinished\nthree done\nIt changed no \
                    file in its own copy of the repository." }),
        ]
    );
}

// What cannot be done with runs is said, and nothing is started: a command
// without what it needs, a name or number that is no agent's or run's, a
// run at work asked what only an ended one can do, a fourth run while three
// work, and a run with no recorded chat or no Git working tree to copy.
#[test]
fn what_cannot_be_done_with_runs_is_said_and_starts_nothing() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut first = opening_as("Runner", json!(null));
    first.extend([
        prompt("one"),
        chunk("nothing"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let spinning = |task: &str| {
        let mut runner = opening_as("Runner", json!(null));
        runner.extend([prompt(task), Step::UntilInputCloses]);
        runner
    };
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let typed = [
        "/run",
        "/run runner",
        "/run nosuch = x",
        "/run 5 = x",
        "/diff",
        "/diff 5",
        "/keep",
        "/keep x",
        "/discard",
        "/discard 0",
        "/stop 5",
        "/run runner = one",
    ];
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        typed.map(line).into(),
        Running {
            runs: vec![first, spinning("two"), spinning("three"), spinning("four")],
            models: &[],
            drawn: vec![then("(run #1 changed no file in its copy)\n", || {
                ["/keep 1", "/diff 1", "/run runner = two"].map(line).into()
            })],
            beside: vec![
                typing("(run #2 · Runner · working)\n", "/run runner = three"),
                typing("(run #3 · Runner · working)\n", "/run runner = four"),
                then("(run #4 · Runner · working)\n", || {
                    let typed = [
                        "/run runner = five",
                        "/run 1 = more",
                        "/run 2 = more",
                        "/keep 2",
                        "/diff 2",
                    ];
                    let mut typed: Vec<Event> = typed.map(line).into();
                    typed.push(Event::Interrupt);
                    typed
                }),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | nothing\n\
         (run #1 changed no file in its copy)\n"
    );
    let asked = |task: &str, id: usize| {
        format!(
            "Run by Runner\n{REACH}\nTask:\n  | {task}\nStart this run?\n\
             (run #{id} · Runner · starting, from the files as they are now)\n\
             (run #{id} · Runner · working)\n"
        )
    };
    let usage = "Usage: /run <agent or model> = <task>, or /run <number> = <message> to send that \
        run back\n";
    let no_run = "(no run with that number; /runs lists them)\n";
    let full = "(three runs are at work already: /runs lists them, and /stop <number> stops \
        one)\n";
    assert_eq!(
        hints,
        format!(
            "{usage}{usage}\
             (asking your other agents what they offer)\n\
             (no agent or model is called `nosuch`: /model lists them; nothing was sent)\n\
             {no_run}\
             Usage: /diff <run's number> [file]\n\
             {no_run}\
             Usage: /keep <run's number>\n\
             {no_run}\
             Usage: /discard <run's number>\n\
             {no_run}\
             (no active review or run with that number; /runs lists them)\n\
             {}\
             (Runner's run #1 (\"one\") changed no file in its copy: nothing to keep)\n\
             (Runner's run #1 (\"one\") changed no file in its copy)\n\
             {}{}{}\
             {full}{full}\
             (run #2 is still at work)\n\
             (run #2 is still at work: wait for it, or /stop 2)\n\
             (run #2 has no record of its files to show: its files are recorded when its turn \
             ends)\n",
            asked("one", 1),
            asked("two", 2),
            asked("three", 3),
            asked("four", 4),
        )
    );
    // No fifth was started, and nothing more was recorded of the four.
    let rows = rows_of_runs(&record);
    let started: Vec<_> = rows
        .iter()
        .map(|row| (&row["run"], &row["runTask"]))
        .collect();
    assert_eq!(
        started,
        [
            (&json!(1), &json!("one")),
            (&json!(1), &serde_json::Value::Null),
            (&json!(2), &json!("two")),
            (&json!(3), &json!("three")),
            (&json!(4), &json!("four")),
        ]
    );

    // Unrecorded, and where no Git working tree is.
    let cases = [
        (Checkout::new(), false, "(a run needs a recorded chat"),
        (Checkout::plain(), true, "(no run can start here"),
    ];
    for (checkout, recorded, said) in cases {
        checkout.write("a.txt", "one\n");
        let mut writer = opening();
        writer.push(Step::UntilInputCloses);
        let (held, drawn, hints, record) = chat_running(
            &checkout,
            writer,
            vec![line("/run runner = one")],
            Running {
                runs: Vec::new(),
                models: &[],
                drawn: Vec::new(),
                beside: vec![then(said, || vec![Event::InputClosed])],
                answer: &mut yes,
                settle: Duration::ZERO,
                recorded,
                asked: None,
                board: None,
            },
        );
        held.unwrap();
        assert_eq!(drawn, "Fake 1.0\n");
        let why = match recorded {
            false => "(a run needs a recorded chat, to keep its copy beside)",
            true => "(no run can start here: this folder is not in a Git working tree)",
        };
        assert_eq!(hints, format!("{why}\n"));
        assert!(rows_of_runs(&record).is_empty(), "{record}");
    }
}

// A run's work is kept only into the files as the developer was shown them:
// changed in between, nothing is kept, and asking again shows its work
// merged with what they have become.
#[test]
fn a_runs_work_is_not_kept_into_files_that_changed_after_they_were_shown() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("add"),
        shell("printf 'made\\n' >made.txt"),
        chunk("made"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let mut questions = 0;
    let mut answer = |asked: &str| {
        if asked != "yes or no? " {
            return None;
        }
        questions += 1;
        // The developer changes a file while the first keeping is asked.
        if questions == 2 {
            checkout.write("b.txt", "mine\n");
        }
        Some("yes")
    };
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = add")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                typing("(run #1 changed 1 file in its copy", "/keep 1"),
                typing("(nothing was kept: the files changed after", "/keep 1"),
                then("(The developer kept the work of", || {
                    vec![Event::InputClosed]
                }),
            ],
            beside: Vec::new(),
            answer: &mut answer,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(checkout.read("made.txt").as_deref(), Some("made\n"));
    assert_eq!(checkout.read("b.txt").as_deref(), Some("mine\n"));
    const KEPT: &str = "The developer kept the work of Runner's run #1 (\"add\") in the files \
        here, changing 1 file: made.txt";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             [Runner · run #1 · finished]\n\
             \x20 | made\n\
             (run #1 changed 1 file in its copy: added made.txt)\n\
             (Files here changed outside any agent's turn, by the developer or a program of \
             theirs: added b.txt)\n\
             (nothing was kept: the files changed after you were shown what would be)\n\
             ({KEPT})\n"
        )
    );
    let keep = |since: &str| {
        format!(
            "To keep what Runner's run #1 (\"add\") changed:\n\
             \x20 made.txt  is added (+1)\n\
             {since}\
             ? Keep this file? yes changes them here; no leaves every file as it is\n"
        )
    };
    let since = "The files here have changed since it began: its changes are merged with them.\n";
    assert_eq!(
        hints.split_once("deletes the copy; /run 1 = <message> sends it back to work)\n"),
        Some((
            format!(
                "Run by Runner\n{REACH}\nTask:\n  | add\nStart this run?\n\
                 (run #1 · Runner · starting, from the files as they are now)\n\
                 (run #1 · Runner · working)\n\
                 (/diff 1 shows them; /keep 1 puts them here, asking first; /discard 1 "
            )
            .as_str(),
            format!(
                "{}{}\
                 (/undo takes that back; each agent is told when it is next sent a message)\n",
                keep(""),
                keep(since)
            )
            .as_str()
        ))
    );
    // It is kept into the files with the developer's change in them.
    let rows = lines_of_record(&record);
    let outside = rows.iter().find(|row| row.get("told").is_some()).unwrap();
    let keep = rows.iter().find(|row| row.get("keep").is_some()).unwrap();
    assert_eq!(keep["was"], outside["snapshot"]);
    assert_eq!(keep["told"], KEPT);
}

// A run's permission request takes the place of a run waiting for a yes,
// which is said; and once nobody is left to answer it, it is refused and
// the run goes on to its end.
#[test]
fn a_runs_permission_request_cancels_a_preview_and_is_refused_once_input_ends() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let ask = checkout.0.join("ask");
    support::fifo(&ask);
    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("one"),
        shell(&format!("read -r go <'{}'", ask.display())),
        permission("r5", "make"),
        answered("r5", "cancelled", None),
        chunk("refused"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    // Yes to the first run; the second waits.
    let mut questions = 0;
    let mut answer = |asked: &str| {
        questions += usize::from(asked == "yes or no? ");
        (asked == "yes or no? " && questions == 1).then_some("yes")
    };
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = one")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: Vec::new(),
            beside: vec![
                typing("(run #1 · Runner · working)\n", "/run runner = two"),
                then("Start this run?\n", || {
                    std::fs::write(&ask, "go\n").unwrap();
                    Vec::new()
                }),
                then("? run #1 · Runner: make\n", || vec![Event::InputClosed]),
            ],
            answer: &mut answer,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | refused\n\
         (run #1 changed no file in its copy)\n"
    );
    assert_eq!(
        hints,
        format!(
            "Run by Runner\n{REACH}\nTask:\n  | one\nStart this run?\n\
             (run #1 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · working)\n\
             Run by Runner\n{REACH}\nTask:\n  | two\nStart this run?\n\
             (run preview cancelled for a run's permission request; use /run again to start \
             it)\n\
             ? run #1 · Runner: make\n\
             \x20 1) Allow   2) Always allow   3) Reject\n"
        )
    );
    // The second was never started.
    let started: Vec<_> = rows_of_runs(&record)
        .into_iter()
        .filter_map(|row| row.get("runTask").cloned())
        .collect();
    assert_eq!(started, [json!("one")]);
}

// Permission requests are shown oldest first, a run's and the writer's
// alike: one a run made while the writer's was shown comes before the
// writer's next.
#[test]
fn permission_requests_are_shown_oldest_first_whoever_made_them() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let got = |name: &str| checkout.0.join(name);
    for fifo in ["run", "writer", "after"] {
        support::fifo(&got(fifo));
    }
    let wait = |fifo: &str| shell(&format!("read -r go <'{}'", got(fifo).display()));
    let go = |fifo: &str| std::fs::write(got(fifo), "go\n").unwrap();
    let (asked, asks) = channel();

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("build"),
        wait("run"),
        permission("r5", "second"),
        answered("r5", "selected", Some("reject")),
        chunk("built"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.extend([
        prompt("go"),
        permission("p7", "first"),
        wait("writer"),
        permission("p8", "third"),
        chunk("asked\n"),
        answered("p7", "selected", Some("allow")),
        answered("p8", "selected", Some("always")),
        wait("after"),
        chunk("ok\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = build")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                // Both came while the first was shown: the run's first.
                typing("asked\n", "1"),
                then("(run #1 changed no file in its copy)\n", || {
                    go("after");
                    Vec::new()
                }),
                then("ok\n", || vec![Event::InputClosed]),
            ],
            beside: vec![
                typing("(run #1 · Runner · working)\n", "go"),
                then("? first\n", || {
                    go("run");
                    asks.recv().unwrap();
                    go("writer");
                    Vec::new()
                }),
                typing("? run #1 · Runner: second\n", "3"),
                typing("? third\n", "2"),
            ],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: Some(asked),
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         asked\n\
         [Runner · run #1 · finished]\n\
         \x20 | built\n\
         (run #1 changed no file in its copy)\n\
         [Writer · Fake]\n\
         ok\n"
    );
    let options = "  1) Allow   2) Always allow   3) Reject\n";
    assert_eq!(
        hints.split_once("(run #1 · Runner · working)\n").unwrap().1,
        format!("? first\n{options}? run #1 · Runner: second\n{options}? third\n{options}")
    );
    let ended = rows_of_runs(&record);
    assert_eq!(ended.last().unwrap()["runEnd"], "finished");
}

// What a run's agent says it used is counted apart, as its runs': each turn
// that said its use counted, one that said nothing named as not counted,
// and how full the agent says its context is.
#[test]
fn a_runs_use_is_counted_apart_as_its_agent_said_it() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);

    let mut runner = opening_as("Runner", json!(null));
    runner.extend([
        prompt("count it"),
        update("usage_update", json!({ "used": 1200, "size": 200_000 })),
        chunk("counted"),
        ended_using(
            3,
            "end_turn",
            json!({ "totalTokens": 7, "inputTokens": 5, "outputTokens": 2 }),
        ),
        prompt("again"),
        chunk("again"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, drawn, hints, _) = chat_running(
        &checkout,
        writer,
        vec![line("/run runner = count it")],
        Running {
            runs: vec![runner],
            models: &[],
            drawn: vec![
                then("(run #1 changed no file in its copy)", || {
                    vec![line("/run 1 = again")]
                }),
                then("(run #1 changed no file in its copy)", || {
                    vec![line("/usage")]
                }),
            ],
            beside: vec![typing("In all: ", "/quit")],
            answer: &mut yes,
            settle: Duration::ZERO,
            recorded: true,
            asked: None,
            board: None,
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         [Runner · run #1 · finished]\n\
         \x20 | counted\n\
         (run #1 changed no file in its copy)\n\
         [Runner · run #1 · finished]\n\
         \x20 | again\n\
         (run #1 changed no file in its copy)\n"
    );
    assert_eq!(
        hints,
        format!(
            "Run by Runner\n\
             {REACH}\n\
             Task:\n\
             \x20 | count it\n\
             Start this run?\n\
             (run #1 · Runner · starting, from the files as they are now)\n\
             (run #1 · Runner · working)\n\
             (run #1 · Runner · sent back to work)\n\
             runner, in runs: 7 tokens in 1 turn: 5 in, 2 out\n\
             \x20   not counted: 1 turn that said nothing\n\
             \x20   context: 1.2k of 200.0k tokens\n\
             In all: 7 tokens, not counting what was not said\n"
        )
    );
}
