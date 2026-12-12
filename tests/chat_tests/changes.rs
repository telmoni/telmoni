//! Snapshots of the files round each turn: changes shown, undone and redone.

use super::*;

// A turn's changes to the files are shown, put back on a yes, and that taken
// back on another: the person's index, branch and commits are never touched,
// and their uncommitted work, staged, unstaged and never seen by Git, is as
// it was once the turn is undone.
#[test]
fn a_turns_changes_are_shown_put_back_and_that_taken_back() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("gone.txt", "going\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    checkout.write("a.txt", "one\ntwo\n");
    checkout.git(&["add", "a.txt"]);
    checkout.write("a.txt", "one\ntwo\nthree\n");
    checkout.write("new.txt", "new\n");
    let before = checkout.state();
    assert!(
        before[0].contains(" MM "),
        "staged and unstaged: {before:?}"
    );

    let mut steps = opening();
    steps.extend([
        prompt("edit"),
        shell("printf 'one\\ntwo\\nTHREE\\nfour\\n' >a.txt"),
        shell("printf 'made\\n' >made.txt"),
        shell("/bin/rm gone.txt"),
        chunk("edited"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let after = std::cell::RefCell::new(None);
    let files = |checkout: &Checkout| {
        ["a.txt", "new.txt", "made.txt", "gone.txt"].map(|path| checkout.read(path))
    };
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "edit"),
            then("> ", || {
                let now = checkout.state();
                // The turn changed the files, and nothing of the person's Git.
                assert_eq!(now[1..], before[1..]);
                *after.borrow_mut() = Some(now);
                vec![line("/changes")]
            }),
            typing("> ", "/changes a.txt"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(checkout.state(), before);
                assert_eq!(
                    files(&checkout),
                    [
                        Some("one\ntwo\nthree\n".to_owned()),
                        Some("new\n".to_owned()),
                        None,
                        Some("going\n".to_owned())
                    ]
                );
                vec![line("/redo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(Some(checkout.state()), *after.borrow());
                assert_eq!(
                    files(&checkout),
                    [
                        Some("one\ntwo\nTHREE\nfour\n".to_owned()),
                        Some("new\n".to_owned()),
                        Some("made\n".to_owned()),
                        None
                    ]
                );
                vec![Event::InputClosed]
            }),
        ],
    );
    held.unwrap();
    let undid = "The developer undid Fake's turn (\"edit\") in the files, putting 3 files back \
                 as before it: a.txt, gone.txt, made.txt";
    let took_back = "The developer took back the undo of Fake's turn (\"edit\"), leaving 3 \
                     files as before that undo: a.txt, gone.txt, made.txt";
    assert_eq!(
        drawn,
        format!("Fake 1.0\nedited\n({undid})\n({took_back})\n")
    );
    assert_eq!(
        hints,
        "> (this turn changed 3 files; /changes shows them and /undo puts them back)\n\
         > Fake's turn (\"edit\") changed 3 files:\n\
         \x20 changed  a.txt  +2 -1\n\
         \x20 deleted  gone.txt  -1\n\
         \x20 added    made.txt  +1\n\
         /changes <file> shows how one changed; /undo puts the turn's files back.\n\
         > In Fake's turn (\"edit\"):\n\
         ± a.txt\n\
         \x20 - three\n\
         \x20 + THREE\n\
         \x20 + four\n\
         > To put back what Fake's turn (\"edit\") changed:\n\
         \x20 a.txt  goes back to how it was\n\
         \x20 gone.txt  comes back\n\
         \x20 made.txt  is deleted\n\
         ? Put these 3 files back? yes does; no leaves every file as it is\n\
         yes or no? (/redo takes that back; each agent is told when it is next sent a message)\n\
         > To take back the undo of Fake's turn (\"edit\"):\n\
         \x20 a.txt  goes back to how it was\n\
         \x20 gone.txt  is deleted\n\
         \x20 made.txt  comes back\n\
         ? Take that back in these 3 files? yes does; no leaves every file as it is\n\
         yes or no? (each agent is told when it is next sent a message)\n\
         > "
    );
    // Each line of the record names the files as they then were: before the
    // turn and after it, and either side of each putting back.
    let rows = lines_of_record(&record);
    assert_eq!(rows.len(), 6, "{record}");
    let (before, after) = (snapshot(&rows[2]), snapshot(&rows[3]));
    assert_ne!(before, after);
    assert_eq!(
        rows[2],
        json!({ "by": "developer", "to": "fake", "text": "edit", "snapshot": before })
    );
    assert_eq!(rows[3]["by"], "fake");
    assert_eq!(
        rows[4],
        json!({ "told": undid, "undo": before, "was": after, "snapshot": before })
    );
    assert_eq!(
        rows[5],
        json!({ "told": took_back, "redo": before, "was": before, "snapshot": after })
    );
}

// What changes in the files between two turns is said once, shown by /brief,
// and told to the agent with the next message; and a file changed again
// since a turn is marked where that turn's files are offered to be put back,
// a no leaving every file as it is.
#[test]
fn a_change_outside_a_turn_is_said_and_told_to_the_agent() {
    const OUTSIDE: &str = "Files here changed outside any agent's turn, by the developer or a \
                           program of theirs: changed a.txt, changed b.txt, added dev.txt";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("b.txt", "b\n");
    let mut steps = opening();
    steps.extend([
        prompt("first"),
        shell("printf 'one\\nagent\\n' >a.txt"),
        done(3, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!("- {OUTSIDE}\\n"),
            r#""text":"second""#,
        ]),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let kept = |checkout: &Checkout| {
        ["a.txt", "b.txt", "dev.txt"].map(|path| checkout.read(path).unwrap())
    };
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "first"),
            then("> ", || {
                checkout.write("a.txt", "one\nagent\nmine\n");
                checkout.write("b.txt", "B\n");
                checkout.write("dev.txt", "dev\n");
                vec![line("/brief")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "no"),
            then("> ", || {
                assert_eq!(kept(&checkout), ["one\nagent\nmine\n", "B\n", "dev\n"]);
                vec![line("second")]
            }),
            typing("> ", "/changes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let said = format!("Fake 1.0\n({OUTSIDE})\n(no file was put back)\n(Fake was sent ");
    assert!(drawn.starts_with(&said), "{drawn}");
    assert!(
        drawn.ends_with(" characters to catch it up)\n") && drawn.lines().count() == 4,
        "{drawn}"
    );
    assert!(
        hints.starts_with(
            "> (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > Fake would be sent:\n"
        ),
        "{hints}"
    );
    assert_eq!(
        hints.matches(&format!("  | - {OUTSIDE}\n")).count(),
        1,
        "{hints}"
    );
    assert!(
        hints.ends_with(
            "> To put back what Fake's turn (\"first\") changed:\n\
             \x20 a.txt  goes back to how it was  (changed again since: that goes too)\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? > > Fake's turn (\"first\") changed 1 file:\n\
             \x20 changed  a.txt  +1 -0\n\
             Since then:\n\
             \x20 changed  a.txt  +1 -0\n\
             \x20 changed  b.txt  +1 -1\n\
             \x20 added    dev.txt  +1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > "
        ),
        "{hints}"
    );
    // The change is on record once, as the files were when it was seen: the
    // second turn began from there, and changed nothing.
    let rows = lines_of_record(&record);
    let told: Vec<_> = rows
        .iter()
        .filter(|row| row.get("told").is_some())
        .collect();
    assert_eq!(told.len(), 1, "{record}");
    let seen = snapshot(told[0]);
    assert_eq!(*told[0], json!({ "told": OUTSIDE, "snapshot": seen }));
    let turns: Vec<_> = rows.iter().filter(|row| row.get("by").is_some()).collect();
    let second: Vec<_> = turns.iter().skip(2).map(|row| snapshot(row)).collect();
    assert_eq!(second, [seen.clone(), seen]);
}

// Each /undo puts back the turn before the last one put back, and each /redo
// takes the last one back, the agent told of each with its next message; a
// turn that then changes a file ends what can be taken back.
#[test]
fn undo_goes_back_a_turn_at_a_time_and_a_new_change_ends_what_redo_takes_back() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "a1\n");
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'a2\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("two"),
        shell("printf 'b\\n' >b.txt"),
        done(4, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            "putting 1 file back as before it: b.txt\\n- The developer undid",
            "putting 1 file back as before it: a.txt\\n- The developer took back",
            "leaving 1 file as before that undo: a.txt\\n- The developer took back",
            "leaving 1 file as before that undo: b.txt\\n- The developer undid",
            r#""text":"three""#,
        ]),
        shell("printf 'c\\n' >c.txt"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let files = |checkout: &Checkout| ["a.txt", "b.txt", "c.txt"].map(|path| checkout.read(path));
    let held = |a: &str, b: Option<&str>| [Some(a.to_owned()), b.map(str::to_owned), None];
    let (ended, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            typing("> ", "two"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(files(&checkout), held("a2\n", None));
                vec![line("/undo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(files(&checkout), held("a1\n", None));
                vec![line("/undo")]
            }),
            typing("> ", "/redo"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(files(&checkout), held("a2\n", None));
                vec![line("/redo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(files(&checkout), held("a2\n", Some("b\n")));
                vec![line("/redo")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(files(&checkout), held("a2\n", None));
                vec![line("three")]
            }),
            typing("> ", "/redo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    ended.unwrap();
    assert_eq!(
        files(&checkout),
        [Some("a2\n".to_owned()), None, Some("c\n".to_owned())]
    );
    let count = |text: &str, part: &str| text.matches(part).count();
    assert_eq!(
        count(&drawn, "(The developer undid Fake's turn (\"two\")"),
        2
    );
    assert_eq!(
        count(&drawn, "(The developer undid Fake's turn (\"one\")"),
        1
    );
    assert_eq!(
        count(
            &drawn,
            "(The developer took back the undo of Fake's turn (\"one\")"
        ),
        1
    );
    assert_eq!(
        count(
            &drawn,
            "(The developer took back the undo of Fake's turn (\"two\")"
        ),
        1
    );
    assert_eq!(
        count(
            &hints,
            "(no turn in this chat has changed a file to put back)\n"
        ),
        1
    );
    assert_eq!(count(&hints, "(no /undo to take back)\n"), 2);
    assert!(
        hints.ends_with(
            "(this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > (no /undo to take back)\n> "
        ),
        "{hints}"
    );
}

// Files that change after the person was shown what would be put back are
// left as they are: the yes was to what was shown.
#[test]
fn files_that_change_after_they_were_shown_are_not_put_back() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'agent\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            typing("> ", "/undo"),
            then("yes or no? ", || {
                checkout.write("other.txt", "mine\n");
                vec![line("yes")]
            }),
            then("> ", || {
                assert_eq!(checkout.read("a.txt").unwrap(), "agent\n");
                vec![line("/undo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.read("other.txt").unwrap(), "mine\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (Files here changed outside any agent's turn, by the developer or a program of \
         theirs: added other.txt)\n\
         (nothing was put back: the files changed after you were shown what would be)\n\
         (The developer undid Fake's turn (\"go\") in the files, putting 1 file back as before \
         it: a.txt)\n"
    );
    assert_eq!(hints.matches("? Put this file back?").count(), 2, "{hints}");
}

// A chat reopened keeps what can be put back and what can be taken back, and
// says what changed in the files while it was closed; and a turn's changes
// are counted from the files as they are when its message is sent, not as
// they were when what the agent would be sent was shown.
#[test]
fn a_reopened_chat_keeps_what_can_be_put_back_and_says_what_changed_meanwhile() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'agent\\n' >a.txt"),
        chunk("did it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, _, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    checkout.write("dev.txt", "mine\n");

    let mut steps = opening();
    steps.extend([
        expect_all(&[r#""method":"session/prompt""#, r#""text":"next""#]),
        shell("printf 'c\\n' >c.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "/redo"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                assert_eq!(checkout.read("a.txt").unwrap(), "agent\n");
                vec![line("next")]
            }),
            // What the agent would be sent is shown for a yes, and the files
            // change while it is.
            then("yes or no? ", || {
                checkout.write("dev2.txt", "mine too\n");
                vec![line("yes")]
            }),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let outside = |file: &str| {
        format!(
            "(Files here changed outside any agent's turn, by the developer or a program of \
             theirs: added {file})\n"
        )
    };
    let shown = format!(
        "Fake 1.0\n\
         (reopened: 3 turns before this; the last 3 follow)\n\
         > go (to Fake)\n\
         [Fake]\n\
         did it\n\
         (The developer undid Fake's turn (\"go\") in the files, putting 1 file back as before \
         it: a.txt)\n\
         (the agent has not seen these: they go with your next message, shown first)\n\
         {}\
         (The developer took back the undo of Fake's turn (\"go\"), leaving 1 file as before \
         that undo: a.txt)\n\
         {}\
         (Fake was sent ",
        outside("dev.txt"),
        outside("dev2.txt")
    );
    assert!(drawn.starts_with(&shown), "{drawn}");
    assert_eq!(drawn.lines().count(), shown.lines().count(), "{drawn}");
    assert!(
        hints.ends_with("(this turn changed 1 file; /changes shows it and /undo puts it back)\n> "),
        "{hints}"
    );
    // The turn began from the files as they were seen when it was sent.
    let rows = lines_of_record(&record);
    let seen = rows.iter().rfind(|row| row.get("told").is_some()).unwrap();
    let sent = rows.iter().rfind(|row| row["by"] == "developer").unwrap();
    assert_eq!(snapshot(sent), snapshot(seen), "{record}");

    // Reopened again, both turns can be put back, the last one first.
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "/undo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let files = ["a.txt", "c.txt", "dev.txt", "dev2.txt"].map(|path| checkout.read(path));
    assert_eq!(
        files,
        [
            Some("one\n".to_owned()),
            None,
            Some("mine\n".to_owned()),
            Some("mine too\n".to_owned())
        ]
    );
    assert!(
        hints.starts_with(
            "(last handoff from fake to fake: the receiving agent answered; the message will \
             not be repeated)\n\
             > To put back what Fake's turn (\"next\") changed:\n\
             \x20 c.txt  is deleted\n\
             ? Put this file back? yes does; no leaves every file as it is\n"
        ),
        "{hints}"
    );
    assert!(
        hints.contains(
            "> To put back what Fake's turn (\"go\") changed:\n\
             \x20 a.txt  goes back to how it was\n"
        ),
        "{hints}"
    );
    assert!(
        hints.ends_with("> (no turn in this chat has changed a file to put back)\n> "),
        "{hints}"
    );
}

// A turn the chat ended in the middle of is said when the chat is reopened,
// with the files that changed since it began: those are shown, each as it
// changed since then, and can be put back.
#[test]
fn a_turn_that_never_finished_is_said_and_can_be_put_back_when_the_chat_is_reopened() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("edit"),
        shell("printf 'half\\n' >a.txt"),
        Step::Exit(1),
    ]);
    let (held, _, _, _) = chat_in(&checkout, steps, vec![typing("> ", "edit")]);
    assert_eq!(held.unwrap_err().to_string(), "the agent stopped");

    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "/changes"),
            typing("> ", "/changes a.txt"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    let unfinished = "Fake's turn (\"edit\") never finished; since it began, by it or outside \
                      it: changed a.txt";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             (reopened: 1 turns before this; the last 1 follow)\n\
             > edit (to Fake)\n\
             (the agent has not seen these: they go with your next message, shown first)\n\
             ({unfinished})\n\
             (The developer undid Fake's turn (\"edit\") in the files, putting 1 file back as \
             before it: a.txt)\n"
        )
    );
    assert_eq!(
        hints,
        "> Fake's turn (\"edit\") never finished; since it began, by it or outside it, 1 file \
         changed:\n\
         \x20 changed  a.txt  +1 -1\n\
         /changes <file> shows how one changed; /undo puts the turn's files back.\n\
         > Since Fake's turn (\"edit\") began, which never finished, by it or outside it:\n\
         ± a.txt\n\
         \x20 - one\n\
         \x20 + half\n\
         > To put back what changed since Fake's turn (\"edit\") began, by it or outside it:\n\
         \x20 a.txt  goes back to how it was\n\
         ? Put this file back? yes does; no leaves every file as it is\n\
         yes or no? (/redo takes that back; each agent is told when it is next sent a message)\n\
         > "
    );
    let rows = lines_of_record(&record);
    let told = rows.iter().find(|row| row.get("unfinished").is_some());
    let told = told.unwrap();
    assert_eq!(
        *told,
        json!({ "told": unfinished, "unfinished": "Fake", "snapshot": snapshot(told) })
    );
}

// A turn that never finished and changed no file is not blamed for what
// changes later: that is told as changed outside a turn, however often the
// chat is reopened.
#[test]
fn a_turn_that_never_finished_and_changed_nothing_is_not_blamed_for_what_changes_later() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([prompt("idle"), Step::Exit(1)]);
    let (held, _, _, _) = chat_in(&checkout, steps, vec![typing("> ", "idle")]);
    held.unwrap_err();

    let reopened = |thens| {
        let mut steps = opening();
        steps.push(Step::UntilInputCloses);
        let (held, drawn, hints, record) = chat_in(&checkout, steps, thens);
        held.unwrap();
        (drawn, hints, record)
    };
    let (drawn, hints, record) = reopened(vec![
        then("> ", || {
            checkout.write("a.txt", "mine\n");
            vec![line("/changes")]
        }),
        then("> ", || vec![Event::InputClosed]),
    ]);
    assert!(!drawn.contains("never finished"), "{drawn}");
    assert!(
        drawn.ends_with(
            "(Files here changed outside any agent's turn, by the developer or a program of \
             theirs: changed a.txt)\n"
        ),
        "{drawn}"
    );
    assert_eq!(
        hints,
        "> (no turn in this chat has changed a file that a snapshot covers)\n> "
    );
    let rows = lines_of_record(&record);
    let closed: Vec<_> = rows
        .iter()
        .filter(|row| row.get("unfinished").is_some())
        .collect();
    assert_eq!(closed.len(), 1, "{record}");
    assert_eq!(
        *closed[0],
        json!({ "unfinished": "Fake", "snapshot": snapshot(closed[0]) })
    );

    let (drawn, hints, _) = reopened(vec![
        typing("> ", "/undo"),
        then("> ", || vec![Event::InputClosed]),
    ]);
    assert!(!drawn.contains("never finished"), "{drawn}");
    assert_eq!(
        hints,
        "> (no turn in this chat has changed a file to put back)\n> "
    );
    assert_eq!(checkout.read("a.txt").unwrap(), "mine\n");
}

// A folder in no Git working tree has no snapshots: the chat goes on, its
// record names none, nothing is kept for it, and each command that needs one
// says why there is none.
#[test]
fn a_folder_in_no_working_tree_says_so_when_a_snapshot_is_asked_for() {
    let checkout = Checkout::plain();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'agent\\n' >a.txt"),
        chunk("did it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            typing("> ", "/changes"),
            typing("> ", "/undo"),
            typing("> ", "/redo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\ndid it\n");
    let none = "(no snapshot of the files here: this folder is not in a Git working tree)\n";
    assert_eq!(hints, format!("> > {none}> {none}> {none}> "));
    let rows = lines_of_record(&record);
    assert_eq!(rows.len(), 4, "{record}");
    assert!(
        rows.iter().all(|row| row.get("snapshot").is_none()),
        "{record}"
    );
    assert!(!checkout.0.join("chats").join("one.files").exists());
    assert_eq!(checkout.read("a.txt").unwrap(), "agent\n");

    // Reopened once the folder is a working tree, it still takes none until
    // one is wanted: its record never saw the files, so nothing is to tell.
    checkout.git(&["init", "--quiet", "--initial-branch=main"]);
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, _, _, _) = chat_in(
        &checkout,
        steps,
        vec![then("> ", || vec![Event::InputClosed])],
    );
    held.unwrap();
    assert!(!checkout.0.join("chats").join("one.files").exists());
}

// A snapshot that cannot be taken is said once and the chat goes on, its
// turns not covered; one is taken again as soon as it can be.
#[test]
fn a_snapshot_that_cannot_be_taken_is_said_once_and_tried_again() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let large = checkout.work().join("large.bin");
    let made = std::fs::File::create(&large).unwrap();
    made.set_len((1 << 28) + 1).unwrap();
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("two"),
        done(4, "end_turn"),
        prompt("three"),
        shell("printf 'three\\n' >a.txt"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            typing("> ", "two"),
            typing("> ", "/undo"),
            then("> ", || {
                std::fs::remove_file(&large).unwrap();
                vec![line("three")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (no snapshot of the files here could be taken: the files here are more than 256 MiB \
         together)\n\
         (The developer undid Fake's turn (\"three\") in the files, putting 1 file back as \
         before it: a.txt)\n"
    );
    assert_eq!(
        hints,
        "> > > (no snapshot of the files here: the files here are more than 256 MiB together)\n\
         > (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
         > To put back what Fake's turn (\"three\") changed:\n\
         \x20 a.txt  goes back to how it was\n\
         ? Put this file back? yes does; no leaves every file as it is\n\
         yes or no? (/redo takes that back; each agent is told when it is next sent a message)\n\
         > "
    );
    let rows = lines_of_record(&record);
    let covered: Vec<bool> = rows
        .iter()
        .filter(|row| row.get("by").is_some())
        .map(|row| row.get("snapshot").is_some())
        .collect();
    assert_eq!(
        covered,
        [false, false, false, false, true, true],
        "{record}"
    );
}

// Files shown for a yes are left as they are when the chat is told to end
// instead, and the list of what is going says what the question is.
#[test]
fn quitting_leaves_the_files_shown_for_a_yes_as_they_are() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'agent\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            typing("> ", "/undo"),
            typing("yes or no? ", "/runs"),
            typing("yes or no? ", "/quit"),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "agent\n");
    assert_eq!(drawn, "Fake 1.0\n");
    assert!(
        hints.ends_with(
            "yes or no? Writer · Fake · files to put back need approval  \n\
             yes or no? (no file was put back)\n"
        ),
        "{hints}"
    );
    assert!(!record.contains("told"), "{record}");
}

// What an agent says it changed where no snapshot covers is named, since it
// is neither shown nor put back: a file outside the folder, one Git ignores
// and one kept out as it may hold a secret. One it named and never wrote is
// not, nor is one a snapshot shows: one it made, and one its turn left
// ignored, which is listed as still there.
#[test]
fn what_an_agent_says_it_changed_where_no_snapshot_covers_is_named() {
    let checkout = Checkout::new();
    checkout.write(".gitignore", "*.log\n");
    checkout.write("a.txt", "one\n");
    checkout.write("gen.txt", "one\n");
    let work = checkout.work();
    let said = |id: &str, path: &str| {
        update(
            "tool_call",
            json!({ "toolCallId": id, "kind": "edit", "title": format!("Edit {id}"),
            "status": "completed", "content": [{ "type": "diff", "path": path,
                "oldText": "", "newText": "x\n" }] }),
        )
    };
    let log = work.join("build.log");
    let mut steps = opening();
    steps.extend([
        prompt("edit"),
        shell("printf 'x\\n' >a.txt"),
        shell("printf 'x\\n' >build.log"),
        shell("printf 'KEY=synthetic\\n' >.env"),
        shell("printf 'x\\n' >made.txt"),
        shell("printf 'x\\n' >gen.txt"),
        shell("printf 'gen.txt\\n' >>.gitignore"),
        said("t1", &work.join("a.txt").to_string_lossy()),
        said("t2", &log.to_string_lossy()),
        said("t3", "/elsewhere/x.txt"),
        said("t4", "never.txt"),
        said("t5", ".env"),
        said("t6", "made.txt"),
        said("t7", "gen.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "edit"),
            typing("> ", "/changes"),
            typing("> ", "/undo"),
            typing("yes or no? ", "no"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let also = format!(
        "Fake also said it changed these, which no snapshot covers, so they are neither shown \
         nor put back: {}, /elsewhere/x.txt, .env\n",
        log.display()
    );
    assert_eq!(
        hints,
        format!(
            "> (this turn changed 4 files; /changes shows them and /undo puts them back)\n\
             > Fake's turn (\"edit\") changed 4 files:\n\
             \x20 changed  .gitignore  +1 -0\n\
             \x20 changed  a.txt  +1 -1\n\
             \x20 unknown  gen.txt  (still there: no snapshot covers it now)\n\
             \x20 added    made.txt  +1\n\
             {also}\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > To put back what Fake's turn (\"edit\") changed:\n\
             \x20 .gitignore  goes back to how it was\n\
             \x20 a.txt  goes back to how it was\n\
             \x20 gen.txt  stays as it is: no snapshot holds what is there now\n\
             \x20 made.txt  is deleted\n\
             {also}\
             ? Put these 3 files back? yes does; no leaves every file as it is\n\
             yes or no? > "
        )
    );
}

// How one file changed is shown line by line where it is text of a length to
// show, and said otherwise; a name that is no file here, one that did not
// change, one no snapshot covers, and a folder are each said to be so.
#[test]
fn how_a_file_changed_is_shown_or_why_it_is_not() {
    let checkout = Checkout::new();
    std::fs::write(checkout.work().join("bin.dat"), b"\x00\x01").unwrap();
    checkout.write("run.sh", "#!/bin/sh\n");
    checkout.write("long.txt", &"line\n".repeat(300_000));
    checkout.write("same.txt", "same\n");
    checkout.write(".env", "KEY=one\n");
    checkout.write("sub/in.txt", "in\n");
    let mut steps = opening();
    steps.extend([
        prompt("odd"),
        shell("printf 'KEY=two\\n' >.env"),
        shell("printf '\\000\\002\\003' >bin.dat"),
        shell("/bin/chmod 755 run.sh"),
        shell("printf 'more\\n' >>long.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let whole = checkout.work().join("run.sh");
    let whole: &'static str = Box::leak(format!("/changes {}", whole.display()).into_boxed_str());
    let (held, _, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "odd"),
            typing("> ", "/changes"),
            typing("> ", "/changes bin.dat"),
            typing("> ", "/changes ./run.sh"),
            typing("> ", whole),
            typing("> ", "/changes long.txt"),
            typing("> ", "/changes same.txt"),
            typing("> ", "/changes ../a.txt"),
            typing("> ", "/changes .env"),
            typing("> ", "/changes nosuch.txt"),
            typing("> ", "/changes sub"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read(".env").unwrap(), "KEY=two\n");
    let run = "> In Fake's turn (\"odd\"):\n± run.sh\n  (its permissions changed)\n";
    assert_eq!(
        hints,
        format!(
            "> (this turn changed 3 files; /changes shows them and /undo puts them back)\n\
             > Fake's turn (\"odd\") changed 3 files:\n\
             \x20 changed  bin.dat  (not text)\n\
             \x20 changed  long.txt  +1 -0\n\
             \x20 changed  run.sh  (its permissions)\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > In Fake's turn (\"odd\"):\n± bin.dat\n  (it is not text)\n\
             {run}{run}\
             > In Fake's turn (\"odd\"):\n± long.txt\n  (it is too long to show here)\n\
             > (`same.txt` did not change in Fake's turn (\"odd\") or since)\n\
             > (`../a.txt` is no file in this folder)\n\
             > (no snapshot covers `.env`: nothing shows whether it changed)\n\
             > (`nosuch.txt` is no file here, and no snapshot holds one)\n\
             > (`sub` is a folder: name a file in it)\n\
             > "
        )
    );
}

// A folder that becomes a Git working tree while its chat is open is
// snapshotted from then on: a turn before that is not covered, and one after
// can be put back.
#[test]
fn a_folder_that_becomes_a_working_tree_is_snapshotted_from_then_on() {
    let checkout = Checkout::plain();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("first"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("second"),
        shell("printf 'three\\n' >a.txt"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "first"),
            typing("> ", "/undo"),
            then("> ", || {
                checkout.git(&["init", "--quiet", "--initial-branch=main"]);
                vec![line("second")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (The developer undid Fake's turn (\"second\") in the files, putting 1 file back as \
         before it: a.txt)\n"
    );
    assert!(
        hints.starts_with(
            "> > (no snapshot of the files here: this folder is not in a Git working tree)\n\
             > (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > To put back what Fake's turn (\"second\") changed:\n"
        ),
        "{hints}"
    );
}

// A file no snapshot covers any longer, one ignored since say, is not said to
// be deleted while it is still there: it is told apart wherever the files are
// listed, and stays as it is when its turn's files are put back.
#[test]
fn a_file_no_snapshot_covers_now_is_not_said_to_be_deleted_and_stays_as_it_is() {
    const OUTSIDE: &str = "Files here changed outside any agent's turn, by the developer or a \
                           program of theirs: added .gitignore, no longer snapshotted out/a.txt";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("make"),
        shell("printf 'two\\n' >a.txt; mkdir out; printf 'made\\n' >out/a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "make"),
            then("> ", || {
                checkout.write(".gitignore", "out/\n");
                vec![line("/changes")]
            }),
            typing("> ", "/changes out/a.txt"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.read("out/a.txt").unwrap(), "made\n");
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             ({OUTSIDE})\n\
             (The developer undid Fake's turn (\"make\") in the files, putting 1 file back as \
             before it: a.txt)\n"
        )
    );
    assert_eq!(
        hints,
        "> (this turn changed 2 files; /changes shows them and /undo puts them back)\n\
         > Fake's turn (\"make\") changed 2 files:\n\
         \x20 changed  a.txt  +1 -1\n\
         \x20 added    out/a.txt  +1\n\
         Since then:\n\
         \x20 added    .gitignore  +1\n\
         \x20 unknown  out/a.txt  (still there: no snapshot covers it now)\n\
         /changes <file> shows how one changed; /undo puts the turn's files back.\n\
         > In Fake's turn (\"make\"):\n\
         ± out/a.txt\n\
         \x20 + made\n\
         Since then:\n\
         ± out/a.txt\n\
         \x20 (it is still there: no snapshot covers it now)\n\
         > To put back what Fake's turn (\"make\") changed:\n\
         \x20 a.txt  goes back to how it was\n\
         \x20 out/a.txt  stays as it is: no snapshot holds what is there now\n\
         ? Put this file back? yes does; no leaves every file as it is\n\
         yes or no? (/redo takes that back; each agent is told when it is next sent a message)\n\
         > "
    );
}

// A turn whose only file no snapshot covers now has nothing to put back: the
// file is named, no question is asked, and it stays.
#[test]
fn a_turn_whose_files_no_snapshot_covers_now_has_nothing_to_put_back() {
    let checkout = Checkout::new();
    let mut steps = opening();
    steps.extend([
        prompt("make"),
        shell("mkdir out; printf 'made\\n' >out/a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "make"),
            then("> ", || {
                checkout.write(".git/info/exclude", "out/\n");
                vec![line("/undo")]
            }),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("out/a.txt").unwrap(), "made\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (Files here changed outside any agent's turn, by the developer or a program of \
         theirs: no longer snapshotted out/a.txt)\n"
    );
    assert_eq!(
        hints,
        "> (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
         > To put back what Fake's turn (\"make\") changed:\n\
         \x20 out/a.txt  stays as it is: no snapshot holds what is there now\n\
         (no file would change: nothing to put back)\n\
         > "
    );
}

// A list of many files is cut short and says how many more there are: in
// what is told of them, where a turn's changes are shown and where they are
// offered to be put back, which still puts every one of them back.
#[test]
fn a_list_of_many_files_is_cut_short_and_every_file_is_still_put_back() {
    let checkout = Checkout::new();
    checkout.write("keep.txt", "kept\n");
    let mut steps = opening();
    steps.extend([
        prompt("many"),
        shell("i=100; while [ $i -lt 301 ]; do printf 'x\\n' >f$i; i=$((i+1)); done"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "many"),
            then("> ", || {
                for n in 100..121 {
                    checkout.write(&format!("f{n}"), "mine\n");
                }
                vec![line("/changes")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let mut there: Vec<String> = std::fs::read_dir(checkout.work())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    there.sort();
    assert_eq!(there, [".git", "keep.txt"]);
    let twenty = |how: &str| {
        let names: Vec<String> = (100..120).map(|n| format!("{how}f{n}")).collect();
        names.join(", ")
    };
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             (Files here changed outside any agent's turn, by the developer or a program of \
             theirs: {}, and 1 more)\n\
             (The developer undid Fake's turn (\"many\") in the files, putting 201 files back as \
             before it: {}, and 181 more)\n",
            twenty("changed "),
            twenty("")
        )
    );
    assert!(
        hints.starts_with(
            "> (this turn changed 201 files; /changes shows them and /undo puts them back)\n\
             > Fake's turn (\"many\") changed 201 files:\n\
             \x20 added    f100  +1\n"
        ),
        "{hints}"
    );
    assert_eq!(hints.matches("\n  added    f").count(), 200, "{hints}");
    assert!(
        hints.contains(
            "\n  added    f299  +1\n\
             \x20 and 1 more\n\
             Since then:\n\
             \x20 changed  f100  +1 -1\n"
        ),
        "{hints}"
    );
    assert_eq!(hints.matches("\n  changed  f").count(), 21, "{hints}");
    assert_eq!(hints.matches("  is deleted").count(), 200, "{hints}");
    let again = "  is deleted  (changed again since: that goes too)\n";
    assert_eq!(hints.matches(again).count(), 21, "{hints}");
    assert!(
        hints.contains(
            "\n  f299  is deleted\n\
             \x20 and 1 more\n\
             ? Put these 201 files back? yes does; no leaves every file as it is\n"
        ),
        "{hints}"
    );
}

// What cannot be put back is left and named: a file a folder now stands in
// place of is said to stay before the question is asked, and one that cannot
// be written is named after it, the others put back.
#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_put_back_is_left_and_named() {
    use std::os::unix::fs::PermissionsExt;
    let checkout = Checkout::new();
    for path in ["a.txt", "b.txt", "ro/c.txt"] {
        checkout.write(path, "one\n");
    }
    let mut steps = opening();
    steps.extend([
        prompt("edit"),
        shell("for f in a.txt b.txt ro/c.txt; do printf 'two\\n' >$f; done"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let locked = checkout.work().join("ro");
    let lock = |mode: u32| {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    // Whoever may write anywhere, as root may, is not stopped by a folder's mode.
    let stopped = std::cell::Cell::new(true);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "edit"),
            then("> ", || {
                std::fs::remove_file(checkout.work().join("b.txt")).unwrap();
                checkout.write("b.txt/mine.txt", "mine\n");
                lock(0o555);
                if std::fs::write(locked.join("probe"), "").is_ok() {
                    std::fs::remove_file(locked.join("probe")).unwrap();
                    stopped.set(false);
                }
                vec![line("/undo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || {
                lock(0o755);
                vec![Event::InputClosed]
            }),
        ],
    );
    lock(0o755);
    held.unwrap();
    assert_eq!(
        hints,
        "> (this turn changed 3 files; /changes shows them and /undo puts them back)\n\
         > To put back what Fake's turn (\"edit\") changed:\n\
         \x20 a.txt  goes back to how it was\n\
         \x20 b.txt  stays as it is: a folder is there now\n\
         \x20 ro/c.txt  goes back to how it was\n\
         ? Put these 2 files back? yes does; no leaves every file as it is\n\
         yes or no? (/redo takes that back; each agent is told when it is next sent a message)\n\
         > "
    );
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.read("b.txt/mine.txt").unwrap(), "mine\n");
    if !stopped.get() {
        return;
    }
    assert_eq!(checkout.read("ro/c.txt").unwrap(), "two\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (Files here changed outside any agent's turn, by the developer or a program of theirs: \
         deleted b.txt, added b.txt/mine.txt)\n\
         (The developer undid Fake's turn (\"edit\") in the files, putting 1 file back as before \
         it: a.txt; not put back: ro/c.txt (Permission denied (os error 13)))\n"
    );
}

// Files that change while a question stands are not the turn's: they are
// said to have changed outside it, and the turn's own changes are counted
// from the files as they are when the answer is given. A turn asked for at
// length is named by the start of what was asked.
#[test]
fn files_that_change_while_a_question_stands_are_not_the_turns() {
    const ASKED: &str = "second, which goes on for long enough that the turn is named by its start";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([prompt("first"), done(3, "end_turn"), Step::UntilInputCloses]);
    let (held, ..) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "first"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();

    let mut steps = opening();
    steps.extend([
        prompt(ASKED),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", ASKED),
            then("yes or no? ", || {
                checkout.write("dev.txt", "dev\n");
                vec![line("yes")]
            }),
            typing("> ", "/changes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert!(
        drawn.contains(
            "\n(Files here changed outside any agent's turn, by the developer or a program of \
             theirs: added dev.txt)\n"
        ),
        "{drawn}"
    );
    let start: String = ASKED.chars().take(60).collect();
    assert!(ASKED.len() > 60 && !start.ends_with(' '), "{start}");
    assert!(
        hints.ends_with(&format!(
            "? Send it to Fake? yes sends it with your message; no sends nothing\n\
             yes or no? (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > Fake's turn (\"{start}…\") changed 1 file:\n\
             \x20 changed  a.txt  +1 -1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > "
        )),
        "{hints}"
    );
}

// What happened to the files is told to every agent with what it missed: one
// that joins later is told of an undo made before it came, its own turn's
// files are put back under its name, and the first agent is told of both
// when the chat goes back to it.
#[test]
fn an_undo_is_told_to_an_agent_that_joins_later_and_to_the_one_gone_back_to() {
    const FIRST: &str = "- The developer undid Fake's turn (\\\"first\\\") in the files, putting 1 \
                         file back as before it: a.txt\\n";
    const SECOND: &str = "- The developer undid Other's turn (\\\"hello\\\") in the files, putting \
                          1 file back as before it: b.txt\\n";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("first"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            FIRST,
            SECOND,
            r#""text":"again""#,
        ]),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let mut other = opening_as("Other", serde_json::Value::Null);
    other.extend([
        expect_all(&[r#""method":"session/prompt""#, FIRST, r#""text":"hello""#]),
        shell("printf 'bee\\n' >b.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in_among(
        &checkout,
        steps,
        vec![("other", "Other", other)],
        vec![
            typing("> ", "first"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "/other hello"),
            typing("yes or no? ", "yes"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "/fake again"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.read("b.txt"), None);
    for told in [
        "\n(The developer undid Fake's turn (\"first\") in the files, putting 1 file back as \
         before it: a.txt)\n",
        "\n(The developer undid Other's turn (\"hello\") in the files, putting 1 file back as \
         before it: b.txt)\n",
    ] {
        assert_eq!(drawn.matches(told).count(), 1, "{drawn}");
    }
    assert!(
        hints.contains(
            "> To put back what Other's turn (\"hello\") changed:\n\
             \x20 b.txt  is deleted\n\
             ? Put this file back? yes does; no leaves every file as it is\n"
        ),
        "{hints}"
    );
}

// What changes while no snapshot can be taken is told once one can be, in a
// line that blames no turn: a turn not seen at both its ends is not one to
// put back, and the next is counted from the files as they are then. Why
// none was taken is said once each time that begins, where it begins, and
// not again after a command has said it; a chat reopened says the same.
#[test]
fn what_changes_while_no_snapshot_can_be_taken_is_told_and_no_turn_is_blamed() {
    const UNSEEN: &str = "Files here changed in an agent's turn or outside one, with no snapshot \
                          of them taken then to say which: ";
    const LARGE: &str = "the files here are more than 256 MiB together";
    let checkout = Checkout::new();
    for name in ["a", "b", "c", "d", "e", "f", "g"] {
        checkout.write(&format!("{name}.txt"), "one\n");
    }
    let large = checkout.work().join("large.bin");
    let grow = || {
        let made = std::fs::File::create(&large).unwrap();
        made.set_len((1 << 28) + 1).unwrap();
    };
    let told = |files: &str| format!("- {UNSEEN}{files}\\n");
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'agent\\n' >a.txt"),
        done(3, "end_turn"),
        // No snapshot at either end.
        prompt("two"),
        shell("printf 'agent\\n' >c.txt"),
        done(4, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            &told("changed b.txt, changed c.txt, changed d.txt"),
            r#""text":"three""#,
        ]),
        shell("printf 'agent\\n' >e.txt"),
        done(5, "end_turn"),
        // None at its end: the agent makes more than one covers.
        prompt("four"),
        shell("printf 'agent\\n' >f.txt"),
        shell("/bin/dd if=/dev/null of=large.bin bs=1 seek=268435457 2>/dev/null"),
        chunk("did four"),
        done(6, "end_turn"),
        // None at its start: the agent deletes that.
        expect_all(&[
            r#""method":"session/prompt""#,
            &told("changed f.txt"),
            r#""text":"five""#,
        ]),
        shell("/bin/rm large.bin"),
        shell("printf 'agent\\n' >g.txt"),
        chunk("did five"),
        done(7, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            then("> ", || {
                grow();
                checkout.write("b.txt", "mine\n");
                vec![line("/changes")]
            }),
            typing("> ", "two"),
            then("> ", || {
                std::fs::remove_file(&large).unwrap();
                checkout.write("d.txt", "mine\n");
                vec![line("three")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "four"),
            then("> ", || {
                std::fs::remove_file(&large).unwrap();
                vec![line("/changes")]
            }),
            then("files back.\n> ", || {
                grow();
                vec![line("five")]
            }),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    let missed = format!("(no snapshot of the files here could be taken: {LARGE})\n");
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             ({UNSEEN}changed b.txt, changed c.txt, changed d.txt)\n\
             (Fake was sent N characters to catch it up)\n\
             (The developer undid Fake's turn (\"three\") in the files, putting 1 file back as \
             before it: e.txt)\n\
             (Fake was sent N characters to catch it up)\n\
             did four\n\
             {missed}\
             ({UNSEEN}changed f.txt)\n\
             {missed}\
             (Fake was sent N characters to catch it up)\n\
             did five\n"
        )
    );
    assert_eq!(
        hints,
        format!(
            "> (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > (no snapshot of the files here: {LARGE})\n\
             > > (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > To put back what Fake's turn (\"three\") changed:\n\
             \x20 e.txt  goes back to how it was\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? (/redo takes that back; each agent is told when it is next sent a \
             message)\n\
             > > Fake's turn (\"one\") changed 1 file:\n\
             \x20 changed  a.txt  +1 -1\n\
             Since then:\n\
             \x20 changed  b.txt  +1 -1\n\
             \x20 changed  c.txt  +1 -1\n\
             \x20 changed  d.txt  +1 -1\n\
             \x20 changed  f.txt  +1 -1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > > "
        )
    );
    let files = ["a", "b", "c", "d", "e", "f", "g"]
        .map(|name| checkout.read(&format!("{name}.txt")).unwrap());
    let kept = ["agent", "mine", "agent", "mine", "one", "agent", "agent"];
    assert_eq!(files, kept.map(|held| format!("{held}\n")));
    // Only the first and third turns were seen at both their ends, and the
    // third began from the files as they were when what had changed was told.
    let rows = lines_of_record(&record);
    let covered: Vec<bool> = rows
        .iter()
        .filter(|row| row.get("by").is_some())
        .map(|row| row.get("snapshot").is_some())
        .collect();
    assert_eq!(
        covered,
        [
            true, true, false, false, true, true, true, false, false, true
        ],
        "{record}"
    );
    let unseen: Vec<_> = rows
        .iter()
        .filter(|row| {
            row["told"]
                .as_str()
                .is_some_and(|told| told.starts_with(UNSEEN))
        })
        .collect();
    assert_eq!(unseen.len(), 2, "{record}");
    let sent: Vec<_> = rows.iter().filter(|row| row["by"] == "developer").collect();
    assert_eq!(snapshot(sent[2]), snapshot(unseen[0]), "{record}");

    // Reopened, the chat tells what the last turn left untold, and still has
    // the two turns it saw whole: the first to put back, the third's undo to
    // take back.
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "/undo"),
            typing("yes or no? ", "no"),
            typing("> ", "/redo"),
            typing("yes or no? ", "no"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert!(
        drawn.ends_with(&format!(
            "({UNSEEN}changed g.txt)\n(no file was put back)\n(no file was put back)\n"
        )),
        "{drawn}"
    );
    assert_eq!(drawn.matches("changed g.txt").count(), 1, "{drawn}");
    assert!(
        hints.ends_with(
            "> To put back what Fake's turn (\"one\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? > To take back the undo of Fake's turn (\"three\"):\n\
             \x20 e.txt  goes back to how it was\n\
             ? Take that back in this file? yes does; no leaves every file as it is\n\
             yes or no? > "
        ),
        "{hints}"
    );
    let rows = lines_of_record(&record);
    let last = rows.iter().rfind(|row| row.get("told").is_some()).unwrap();
    let seen = snapshot(last);
    assert_eq!(
        *last,
        json!({ "told": format!("{UNSEEN}changed g.txt"), "snapshot": seen })
    );
}

// An undo that leaves the files more than a snapshot covers cannot be taken
// back, and says so: its turn is no longer one to put back, and what the
// files are then is told, by the chat reopened too, once a snapshot can be
// taken again.
#[test]
fn an_undo_with_no_snapshot_after_it_cannot_be_taken_back() {
    const LARGE: &str = "the files here are more than 256 MiB together";
    let checkout = Checkout::new();
    // With this file, exactly what a snapshot covers.
    checkout.write("a.txt", "aaaaaaaaaaaaaaaaaaa\n");
    let big = std::fs::File::create(checkout.work().join("big.bin")).unwrap();
    big.set_len((1 << 28) - 20).unwrap();
    let mut steps = opening();
    steps.extend([
        prompt("shrink"),
        shell("printf 'a\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "shrink"),
            // Ten bytes more: with the file as it was, more than is covered.
            then("> ", || {
                checkout.write("b.txt", "123456789\n");
                vec![line("/undo")]
            }),
            typing("yes or no? ", "yes"),
            typing("> ", "/redo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "aaaaaaaaaaaaaaaaaaa\n");
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             (Files here changed outside any agent's turn, by the developer or a program of \
             theirs: added b.txt)\n\
             (The developer undid Fake's turn (\"shrink\") in the files, putting 1 file back as \
             before it: a.txt)\n\
             (no snapshot of the files here could be taken: {LARGE})\n"
        )
    );
    assert_eq!(
        hints,
        format!(
            "> (taking a first snapshot of the files here)\n\
             (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > To put back what Fake's turn (\"shrink\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? (no snapshot could be taken after: this cannot be taken back)\n\
             > (no snapshot of the files here: {LARGE})\n\
             > "
        )
    );
    let rows = lines_of_record(&record);
    let undo = rows.iter().find(|row| row.get("undo").is_some()).unwrap();
    assert!(
        undo.get("snapshot").is_none() && undo["was"].is_string(),
        "{record}"
    );

    std::fs::remove_file(checkout.work().join("b.txt")).unwrap();
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "/redo"),
            typing("> ", "/undo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert!(
        drawn.ends_with(
            "(Files here changed in an agent's turn or outside one, with no snapshot of them \
             taken then to say which: changed a.txt, deleted b.txt)\n"
        ),
        "{drawn}"
    );
    assert!(
        hints.ends_with(
            "> (no /undo to take back)\n\
             > (no turn in this chat has changed a file to put back)\n\
             > "
        ),
        "{hints}"
    );
}

// A folder that is no working tree any longer, its chat having seen the
// files, has that said when a message is next sent: the turn is not covered,
// and the snapshots taken before are kept.
#[test]
fn a_folder_that_is_no_working_tree_any_longer_is_said_when_a_message_is_sent() {
    const NONE: &str = "this folder is not in a Git working tree";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, _, _) = chat_in(
        &checkout,
        steps,
        vec![typing("> ", "go"), then("> ", || vec![Event::InputClosed])],
    );
    held.unwrap();
    std::fs::remove_dir_all(checkout.work().join(".git")).unwrap();

    let mut steps = opening();
    steps.extend([
        expect_all(&[r#""method":"session/prompt""#, r#""text":"next""#]),
        shell("printf 'three\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "next"),
            typing("yes or no? ", "yes"),
            typing("> ", "/undo"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
    let said = format!("(no snapshot of the files here could be taken: {NONE})\n");
    assert_eq!(drawn.matches(&said).count(), 1, "{drawn}");
    assert!(
        counted(&drawn).ends_with(&format!(
            "{said}(Fake was sent N characters to catch it up)\n"
        )),
        "{drawn}"
    );
    assert!(
        hints.ends_with(&format!(
            "yes or no? > (no snapshot of the files here: {NONE})\n> "
        )),
        "{hints}"
    );
    let rows = lines_of_record(&record);
    let covered: Vec<bool> = rows
        .iter()
        .filter(|row| row.get("by").is_some())
        .map(|row| row.get("snapshot").is_some())
        .collect();
    assert_eq!(covered, [true, true, false, false], "{record}");
    assert!(checkout.0.join("chats").join("one.files").is_dir());
}

// A turn the agent could not finish, and one the person stopped, have what
// they changed in the files shown and put back like any other.
#[test]
fn a_turn_that_failed_or_was_stopped_has_its_changes_shown_and_put_back() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("b.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'half\\n' >a.txt"),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 3,
            "error": { "code": -32603, "message": "over its limit" } })),
        prompt("two"),
        shell("printf 'half\\n' >b.txt"),
        expect(r#""method":"session/cancel""#),
        done(4, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            then("> ", || vec![line("two"), Event::Interrupt]),
            typing("> ", "/changes"),
            typing("files back.\n> ", "/undo"),
            typing("yes or no? ", "yes"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.read("b.txt").unwrap(), "one\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (the agent could not answer: over its limit)\n\
         (stopping this turn; interrupt again to end the chat)\n\
         (stopped)\n\
         (The developer undid Fake's turn (\"two\") in the files, putting 1 file back as before \
         it: b.txt)\n\
         (The developer undid Fake's turn (\"one\") in the files, putting 1 file back as before \
         it: a.txt)\n"
    );
    let changed = "(this turn changed 1 file; /changes shows it and /undo puts it back)\n";
    let taken = "(/redo takes that back; each agent is told when it is next sent a message)\n";
    let asked = "? Put this file back? yes does; no leaves every file as it is\n";
    assert_eq!(
        hints,
        format!(
            "> {changed}\
             > {changed}\
             > Fake's turn (\"two\") changed 1 file:\n\
             \x20 changed  b.txt  +1 -1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > To put back what Fake's turn (\"two\") changed:\n\
             \x20 b.txt  goes back to how it was\n\
             {asked}\
             yes or no? {taken}\
             > To put back what Fake's turn (\"one\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             {asked}\
             yes or no? {taken}\
             > "
        )
    );
}

// What the person does to their repository between two turns, a commit say,
// is nothing to tell while the files stay as they are; and putting a turn's
// files back leaves that commit as it is.
#[test]
fn a_commit_between_turns_is_nothing_to_tell_and_is_left_as_it_is() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.git(&["add", "."]);
    checkout.git(&["commit", "--quiet", "-m", "first"]);
    let mut steps = opening();
    steps.extend([
        prompt("edit"),
        shell("printf 'agent\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("again"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let committed = std::cell::RefCell::new(String::new());
    let (held, drawn, _, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "edit"),
            then("> ", || {
                checkout.git(&["commit", "--quiet", "-am", "the agent's"]);
                *committed.borrow_mut() = checkout.git(&["rev-parse", "HEAD"]);
                vec![line("again")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (The developer undid Fake's turn (\"edit\") in the files, putting 1 file back as before \
         it: a.txt)\n"
    );
    let rows = lines_of_record(&record);
    let told = rows.iter().filter(|row| row.get("told").is_some()).count();
    assert_eq!(told, 1, "{record}");
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(checkout.git(&["rev-parse", "HEAD"]), *committed.borrow());
    assert_eq!(checkout.git(&["status", "--porcelain"]), " M a.txt\n");
}

// A turn begun and ended with no snapshot that changes no file leaves
// nothing to tell once one can be taken, and the turn after is counted
// from the files as they are then.
#[test]
fn a_turn_with_no_snapshot_that_changes_nothing_leaves_nothing_to_tell() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let large = checkout.work().join("large.bin");
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("two"),
        done(4, "end_turn"),
        prompt("three"),
        shell("printf 'three\\n' >a.txt"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            then("> ", || {
                let made = std::fs::File::create(&large).unwrap();
                made.set_len((1 << 28) + 1).unwrap();
                vec![line("two")]
            }),
            then("> ", || {
                std::fs::remove_file(&large).unwrap();
                vec![line("three")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (no snapshot of the files here could be taken: the files here are more than 256 MiB \
         together)\n\
         (The developer undid Fake's turn (\"three\") in the files, putting 1 file back as \
         before it: a.txt)\n"
    );
    let changed = "(this turn changed 1 file; /changes shows it and /undo puts it back)\n";
    assert!(
        hints.starts_with(&format!(
            "> {changed}> > {changed}> To put back what Fake's turn (\"three\") changed:\n"
        )),
        "{hints}"
    );
    let rows = lines_of_record(&record);
    let told = rows.iter().filter(|row| row.get("told").is_some()).count();
    assert_eq!(told, 1, "{record}");
}

// A chat that is not recorded keeps no snapshots, and each command that
// needs one says so.
#[test]
fn a_chat_that_is_not_recorded_keeps_no_snapshots_and_says_so() {
    let mut steps = opening();
    steps.push(Step::UntilInputCloses);
    let (held, drawn) = chat(
        steps,
        vec![
            line("/changes"),
            line("/undo"),
            line("/redo"),
            Event::InputClosed,
        ],
        vec![],
    );
    held.unwrap();
    let none = "(no snapshot of the files here: this chat keeps none)\n";
    assert_eq!(drawn, format!("Fake 1.0\n{none}{none}{none}"));
}

// A snapshot that can no longer be taken once a message was shown for a yes
// is said when the yes is given: the turn is not counted from the files as
// they were seen before the question, and what it changed is told with
// nothing to say that it did.
#[test]
fn a_snapshot_that_cannot_be_taken_after_a_yes_is_said_then() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    checkout.write("b.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, _, _) = chat_in(
        &checkout,
        steps,
        vec![typing("> ", "go"), then("> ", || vec![Event::InputClosed])],
    );
    held.unwrap();

    let large = checkout.work().join("large.bin");
    let mut steps = opening();
    steps.extend([
        expect_all(&[r#""method":"session/prompt""#, r#""text":"next""#]),
        shell("/bin/rm large.bin"),
        shell("printf 'two\\n' >b.txt"),
        chunk("did next"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "next"),
            then("yes or no? ", || {
                let made = std::fs::File::create(&large).unwrap();
                made.set_len((1 << 28) + 1).unwrap();
                vec![line("yes")]
            }),
            typing("> ", "/undo"),
            typing("yes or no? ", "no"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert!(
        counted(&drawn).ends_with(
            "(no snapshot of the files here could be taken: the files here are more than 256 \
             MiB together)\n\
             (Fake was sent N characters to catch it up)\n\
             did next\n\
             (Files here changed in an agent's turn or outside one, with no snapshot of them \
             taken then to say which: changed b.txt)\n\
             (no file was put back)\n"
        ),
        "{drawn}"
    );
    // Only the first turn is one to put back.
    assert!(
        hints.ends_with(
            "yes or no? > To put back what Fake's turn (\"go\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? > "
        ),
        "{hints}"
    );
    let rows = lines_of_record(&record);
    let covered: Vec<bool> = rows
        .iter()
        .filter(|row| row.get("by").is_some())
        .map(|row| row.get("snapshot").is_some())
        .collect();
    assert_eq!(covered, [true, true, false, true], "{record}");
}

// A turn begun with no snapshot that ends with the files as they were last
// seen changed nothing in all: what changes after it changed outside a turn.
#[test]
fn a_turn_begun_unseen_that_ends_as_the_files_were_last_seen_hides_nothing() {
    const OUTSIDE: &str = "Files here changed outside any agent's turn, by the developer or a \
                           program of theirs: added c.txt";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let large = checkout.work().join("large.bin");
    let mut steps = opening();
    steps.extend([
        prompt("one"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("two"),
        shell("/bin/rm large.bin"),
        done(4, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!("- {OUTSIDE}\\n"),
            r#""text":"three""#,
        ]),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "one"),
            then("> ", || {
                let made = std::fs::File::create(&large).unwrap();
                made.set_len((1 << 28) + 1).unwrap();
                vec![line("two")]
            }),
            then("> ", || {
                checkout.write("c.txt", "mine\n");
                vec![line("three")]
            }),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             (no snapshot of the files here could be taken: the files here are more than 256 \
             MiB together)\n\
             ({OUTSIDE})\n\
             (Fake was sent N characters to catch it up)\n"
        )
    );
    assert_eq!(hints.matches("(this turn changed ").count(), 1, "{hints}");
    let rows = lines_of_record(&record);
    let covered: Vec<bool> = rows
        .iter()
        .filter(|row| row.get("by").is_some())
        .map(|row| row.get("snapshot").is_some())
        .collect();
    assert_eq!(covered, [true, true, false, true, true, true], "{record}");
}

/// Deletes from the store of the chat in `checkout` the list of files the
/// snapshot `tree` is, as a store that lost a part of itself has it.
fn lose(checkout: &Checkout, tree: &str) {
    let (folder, file) = tree.split_at(2);
    let objects = checkout.0.join("chats").join("one.files").join("objects");
    std::fs::remove_file(objects.join(folder).join(file)).unwrap();
}

// Snapshots that can no longer be read are said to be so wherever one is
// wanted, and nothing is asked or put back from them; the turns after are
// shown and put back as ever.
#[test]
fn snapshots_that_can_no_longer_be_read_are_said_and_nothing_is_put_back_from_them() {
    const OUTSIDE: &str = "Files here changed outside any agent's turn, by the developer or a \
                           program of theirs: which ones could not be read";
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        expect_all(&[
            r#""method":"session/prompt""#,
            &format!("- {OUTSIDE}\\n"),
            r#""text":"next""#,
        ]),
        shell("printf 'four\\n' >a.txt"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let first = std::cell::RefCell::new(String::new());
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            then("> ", || {
                let taken = snapshots(&checkout);
                assert_eq!(taken.len(), 2, "{taken:?}");
                lose(&checkout, &taken[0]);
                first.borrow_mut().clone_from(&taken[0]);
                vec![line("/changes")]
            }),
            typing("> ", "/changes a.txt"),
            typing("> ", "/undo"),
            then("> ", || {
                lose(&checkout, &snapshots(&checkout)[1]);
                checkout.write("a.txt", "three\n");
                vec![line("/changes")]
            }),
            typing("> ", "next"),
            typing("> ", "/changes"),
            typing("> ", "/undo"),
            then("yes or no? ", || {
                let taken = snapshots(&checkout);
                assert_eq!(taken.len(), 5, "{taken:?}");
                assert_eq!(taken[2], taken[3]);
                lose(&checkout, &taken[3]);
                vec![line("yes")]
            }),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "four\n");
    // Git's own words for a snapshot its store lacks.
    let unread = format!(
        "(the snapshots for that could not be read: git: fatal: bad object {})\n",
        first.borrow()
    );
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             ({OUTSIDE})\n\
             (Fake was sent N characters to catch it up)\n\
             (nothing was put back: git: fatal: not a tree object)\n"
        )
    );
    assert_eq!(
        hints,
        format!(
            "> (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > {unread}> {unread}> {unread}> {unread}\
             > (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             > Fake's turn (\"next\") changed 1 file:\n\
             \x20 changed  a.txt  +1 -1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             > To put back what Fake's turn (\"next\") changed:\n\
             \x20 a.txt  goes back to how it was\n\
             ? Put this file back? yes does; no leaves every file as it is\n\
             yes or no? > "
        )
    );
}

// Files are not put back when no snapshot of them can be taken first, which
// is said with why, once; they are put back when one can be.
#[test]
fn files_are_not_put_back_when_no_snapshot_of_them_can_be_taken_first() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "one\n");
    let large = checkout.work().join("large.bin");
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("next"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "go"),
            typing("> ", "/undo"),
            then("yes or no? ", || {
                let made = std::fs::File::create(&large).unwrap();
                made.set_len((1 << 28) + 1).unwrap();
                vec![line("yes")]
            }),
            then("> ", || {
                assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
                vec![line("next")]
            }),
            then("> ", || {
                std::fs::remove_file(&large).unwrap();
                vec![line("/undo")]
            }),
            typing("yes or no? ", "yes"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "one\n");
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         (nothing was put back: no snapshot of the files could be taken first: the files here \
         are more than 256 MiB together)\n\
         (The developer undid Fake's turn (\"go\") in the files, putting 1 file back as before \
         it: a.txt)\n"
    );
    let asked = "> To put back what Fake's turn (\"go\") changed:\n\
                 \x20 a.txt  goes back to how it was\n\
                 ? Put this file back? yes does; no leaves every file as it is\n\
                 yes or no? ";
    assert_eq!(
        hints,
        format!(
            "> (this turn changed 1 file; /changes shows it and /undo puts it back)\n\
             {asked}> {asked}\
             (/redo takes that back; each agent is told when it is next sent a message)\n\
             > "
        )
    );
}
