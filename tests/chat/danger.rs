//! What can destroy work is asked about with its agent, its folder and the
//! whole of it, and takes a yes in full.

use super::*;

/// The call `id` that runs `command`, as far as `more` says of it.
fn runs(id: &str, command: &str, more: serde_json::Value) -> serde_json::Value {
    let mut call = json!({ "toolCallId": id, "title": "Terminal", "kind": "execute",
        "rawInput": { "command": command } });
    let more = more.as_object().unwrap().clone();
    call.as_object_mut().unwrap().extend(more);
    call
}

// ⚠ No key pressed out of habit allows it, and nothing does for good. What is
// asked says who would run what, whole, and where.
#[test]
fn what_can_destroy_work_is_allowed_by_a_yes_in_full_alone() {
    let options = json!([
        { "optionId": "always", "name": "Always allow", "kind": "allow_always" },
        { "optionId": "once", "name": "Allow", "kind": "allow_once" },
        { "optionId": "no", "name": "Reject", "kind": "reject_once" }]);
    let request = |id: &str, call: serde_json::Value| {
        Step::Send(
            json!({ "jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": { "sessionId": "s1", "toolCall": call, "options": options } }),
        )
    };
    let sub = json!({ "rawInput": { "command": "cd out &&\nrm -rf *", "cwd": "sub" } });
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        request("p1", runs("t1", "", sub)),
        answered("p1", "selected", Some("once")),
        request("p2", runs("t2", "git push --force", json!({}))),
        answered("p2", "selected", Some("no")),
        // Any other is asked about as before.
        request("p3", runs("t3", "make", json!({}))),
        answered("p3", "selected", Some("always")),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let refused = "allows it; no refuses it)\n";
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("and only this once)\n", vec![line("y")]),
            (refused, vec![line("1")]),
            (refused, vec![line("a")]),
            (refused, vec![line("yes")]),
            ("changes or commits. ", vec![line("n")]),
            ("3) Reject\n", vec![line("a"), Event::InputClosed]),
        ],
    );
    held.unwrap();
    let how = ": only yes, in full, allows it, and only this once)\n";
    let folders = drawn.split("Fake would do it in ").skip(1);
    let folders: Vec<&str> = folders
        .map(|rest| rest.split_once(how).unwrap().0)
        .collect();
    let [sub, work] = folders[..] else {
        panic!("{drawn}");
    };
    assert_eq!(sub, format!("{work}/sub"));
    assert!(work.starts_with(std::env::temp_dir().to_str().unwrap()));
    for (asked, folder) in [
        (
            "? $ cd out &&\n    rm -rf *\n  Fake calls it: \"Terminal\"\n  cwd: sub\n  1) Allow\n  \
             2) Reject\n  (⚠ this can delete files. Fake would do it in ",
            sub,
        ),
        (
            "? $ git push --force\n  Fake calls it: \"Terminal\"\n  1) Allow\n  2) Reject\n  \
             (⚠ this can throw away changes or commits. Fake would do it in ",
            work,
        ),
    ] {
        let asked = format!("{asked}{folder}{how}");
        assert_eq!(drawn.matches(&asked).count(), 1, "{asked}\n{drawn}");
    }
    let again = "(nothing was answered: this can delete files, and only yes, in full, allows it; \
                 no refuses it)\n";
    assert_eq!(drawn.matches(again).count(), 3, "{drawn}");
    assert!(drawn.contains("? $ make\n"), "{drawn}");
    assert!(drawn.contains("  1) Always allow\n"), "{drawn}");
}

// Nothing can hold up what an agent does without asking. That it did not is
// said once, under what it did, and of nothing else.
#[test]
fn what_destroys_work_unasked_is_said_under_it() {
    let over = |id: &str, printed: &str| {
        let content =
            json!([{ "type": "content", "content": { "type": "text", "text": printed } }]);
        let said = json!({ "toolCallId": id, "status": "completed", "content": content });
        update("tool_call_update", said)
    };
    let begins = |id: &str, command: &str| {
        let going = json!({ "status": "in_progress" });
        update("tool_call", runs(id, command, going))
    };
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        begins("t1", "rm a"),
        over("t1", "removed a"),
        // Its end, said again with more.
        over("t1", "removed a\nand b"),
        begins("t2", "make"),
        over("t2", "made"),
        // By what is there: a file, and else a branch.
        shell("echo >made.txt"),
        begins("t4", "git checkout made.txt"),
        over("t4", "a file"),
        begins("t5", "git checkout main"),
        over("t5", "a branch"),
        asks("p1", runs("t3", "rm c", json!({}))),
        answered("p1", "selected", Some("once")),
        begins("t3", "rm c"),
        over("t3", "removed c"),
        // The same id, for another call.
        begins("t3", "rm d"),
        update(
            "tool_call_update",
            json!({ "toolCallId": "t3", "status": "failed" }),
        ),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![(
            "and only this once)\n",
            vec![line("yes"), Event::InputClosed],
        )],
    );
    held.unwrap();
    let unasked = "  (⚠ Fake did not ask before that: it can delete files)\n";
    assert_eq!(drawn.matches(unasked).count(), 2, "{drawn}");
    for shown in [
        format!("$ rm a\n  removed a\n{unasked}  and b\n"),
        format!("$ rm d\n  (failed)\n{unasked}"),
    ] {
        assert!(drawn.contains(&shown), "{shown}\n{drawn}");
    }
    let loses = "  a file\n  (⚠ Fake did not ask before that: it can throw away changes or \
                 commits)\n";
    assert_eq!(drawn.matches("did not ask").count(), 3, "{drawn}");
    assert!(drawn.contains(loses), "{drawn}");
}

// A yes is to what was asked, and to no more: what ran under it, and was never
// said, is marked as what nobody asked about is. So is what an agent says that it
// did after a no, or before any answer. One that it says failed is how most tell
// of a no; and the same command in other words is what was allowed.
#[test]
fn what_destroys_work_without_a_yes_to_it_is_said_under_it() {
    let ran = |command: serde_json::Value| json!({ "rawInput": { "command": command } });
    let as_asked = || json!({});
    let deletes = |id: &str, file: &str| {
        json!({ "toolCallId": id, "title": format!("Delete {file}"), "kind": "delete",
            "rawInput": { "path": file } })
    };
    let yes = |id: &str| answered(id, "selected", Some("once"));
    let no = |id: &str| answered(id, "selected", Some("no"));
    for v2 in [false, true] {
        let ends = |id: &str, status: &str, more: serde_json::Value| {
            let mut fields = more;
            fields["status"] = json!(status);
            tells_call(v2, false, id, fields)
        };
        let mut steps = begun(v2);
        steps.extend([
            asks_in(v2, "p1", runs("t1", "ls", json!({}))),
            yes("p1"),
            ends("t1", "completed", ran(json!("rm -rf one"))),
            asks_in(v2, "p2", runs("t2", "rm two", json!({}))),
            yes("p2"),
            ends("t2", "completed", ran(json!("rm two; rm -rf three"))),
            asks_in(v2, "p3", runs("t3", "rm four", json!({}))),
            no("p3"),
            ends("t3", "completed", as_asked()),
            asks_in(v2, "p4", runs("t4", "rm five", json!({}))),
            no("p4"),
            ends("t4", "failed", as_asked()),
            asks_in(v2, "p5", runs("t5", "rm 'my six'", json!({}))),
            yes("p5"),
            ends(
                "t5",
                "completed",
                ran(json!(["bash", "-lc", "cd . && rm 'my six'"])),
            ),
            tells_call(v2, true, "t6", deletes("t6", "seven")),
            ends("t6", "completed", as_asked()),
            asks_in(v2, "p7", deletes("t7", "eight")),
            yes("p7"),
            ends("t7", "completed", as_asked()),
            asks_in(v2, "p8", runs("t8", "rm nine", json!({}))),
            ends("t8", "completed", as_asked()),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let (held, drawn) = chat(
            steps,
            vec![line("go")],
            vec![
                ("? $ ls\n", vec![line("y")]),
                ("? $ rm two\n", vec![line("yes")]),
                ("? $ rm four\n", vec![line("no")]),
                ("? $ rm five\n", vec![line("no")]),
                ("? $ rm 'my six'\n", vec![line("yes")]),
                ("\"Delete eight\"\n", vec![line("yes")]),
                ("turn ended before your answer)", vec![Event::InputClosed]),
            ],
        );
        held.unwrap();
        let unsaid = "  (⚠ Fake did not say that as it asked: it can delete files)\n";
        let no_yes = "  (⚠ Fake did that without a yes here: it can delete files)\n";
        let unasked = "  (⚠ Fake did not ask before that: it can delete files)\n";
        for shown in [
            format!("$ rm -rf one\n{unsaid}"),
            format!("$ rm two; rm -rf three\n{unsaid}"),
            format!("$ rm four\n{no_yes}"),
            format!("· Delete seven\n{unasked}"),
            format!("$ rm nine\n{no_yes}"),
        ] {
            assert_eq!(drawn.matches(&shown).count(), 1, "{shown}\n{drawn}");
        }
        let marks = drawn.matches("  (⚠ Fake did").count();
        assert_eq!(marks, 5, "v2: {v2}\n{drawn}");
    }
}

// To v2 a command can be asked about by itself, for a call or for none that is
// known yet: it is shown with its folder, takes a yes in full, and is that to
// the command alone.
#[test]
fn a_command_that_v2_asks_about_by_itself_can_destroy_work_too() {
    let asks = |id: &str, command: &str, call: Option<&str>| {
        let Step::Send(mut ask) = asks_v2(json!({ "title": "Run it?", "subject": {
            "type": "command", "command": command, "cwd": "/w", "toolCallId": call } }))
        else {
            unreachable!()
        };
        ask["id"] = json!(id);
        Step::Send(ask)
    };
    let ran = |id: &str, command: &str| {
        let did = json!({ "status": "completed" });
        tells_call(true, false, id, runs(id, command, did))
    };
    let mut steps = begun(true);
    steps.extend([
        asks("p1", "rm one", Some("t1")),
        answered("p1", "selected", None),
        ran("t1", "rm one"),
        asks("p2", "rm two", Some("t2")),
        answered("p2", "selected", None),
        ran("t2", "rm two three"),
        asks("p3", "rm four", None),
        answered("p3", "selected", None),
        ran("t3", "rm four"),
        state("idle", Some("end_turn")),
        Step::UntilInputCloses,
    ]);
    let (held, drawn) = chat(
        steps,
        vec![line("go")],
        vec![
            ("? $ rm one\n", vec![line("y"), line("yes")]),
            ("? $ rm two\n", vec![line("yes")]),
            ("? $ rm four\n", vec![line("yes"), Event::InputClosed]),
        ],
    );
    held.unwrap();
    let shown = "(⚠ this can delete files. Fake would do it in /w: only yes, in full, allows it, \
                 and only this once)\n";
    assert_eq!(drawn.matches(shown).count(), 3, "{drawn}");
    let again = "(nothing was answered: this can delete files, and only yes, in full, allows it; \
                 no refuses it)\n";
    assert_eq!(drawn.matches(again).count(), 1, "{drawn}");
    let unsaid = "$ rm two three\n  (⚠ Fake did not say that as it asked: it can delete files)\n";
    assert_eq!(drawn.matches(unsaid).count(), 1, "{drawn}");
    assert_eq!(drawn.matches("  (⚠ Fake did").count(), 1, "{drawn}");
}

// ⚠ A turn can end with no word of what became of a command that its agent began
// unasked: the person stopped it, the agent died, or it just said no more. That it
// did not ask is said then, and not once more where the end comes after all.
// Nothing is said so of one that was asked about, or that never began.
#[test]
fn what_destroys_work_unasked_is_said_though_nothing_says_that_it_ended() {
    let begins = |id: &str, command: &str, status: &str| {
        let status = json!({ "status": status });
        update("tool_call", runs(id, command, status))
    };
    let ended = json!({ "toolCallId": "t1", "status": "completed" });
    let ends_late = vec![
        done(3, "end_turn"),
        prompt("next"),
        update("tool_call_update", ended),
        chunk("GONE"),
        done(4, "end_turn"),
    ];
    let stops = expect(r#""method":"session/cancel""#);
    let shown = "$ git gc --prune=now\n";
    let over = "throw away changes or commits)\n$ git gc --prune=now\n";
    for (how, last, cues) in [
        (
            "said no more",
            ends_late,
            vec![
                (over, vec![line("next")]),
                ("GONE", vec![Event::InputClosed]),
            ],
        ),
        (
            "stopped",
            vec![stops, done(3, "cancelled")],
            vec![
                (shown, vec![Event::Interrupt]),
                (over, vec![Event::InputClosed]),
            ],
        ),
        ("died", vec![Step::Exit(1)], vec![]),
    ] {
        let mut steps = opening();
        steps.extend([
            prompt("go"),
            begins("t1", "rm a &&\n  rm b", "in_progress"),
            begins("t2", "git clean -f", "pending"),
            begins("t3", "make", "in_progress"),
            asks("p1", runs("t4", "rm c", json!({}))),
            answered("p1", "selected", Some("once")),
            begins("t4", "rm c", "in_progress"),
            // Asked about only once it was said to run; and what a yes to another
            // is none to.
            begins("t6", "rm d", "in_progress"),
            asks("p2", runs("t6", "rm d", json!({}))),
            answered("p2", "selected", Some("once")),
            asks("p3", runs("t7", "ls", json!({}))),
            answered("p3", "selected", Some("once")),
            begins("t7", "rm e", "in_progress"),
            begins("t5", "git gc --prune=now", "in_progress"),
        ]);
        steps.extend(last);
        steps.push(Step::UntilInputCloses);
        let mut all = vec![
            ("? $ rm c\n", vec![line("yes")]),
            ("? $ rm d\n", vec![line("yes")]),
            ("? $ ls\n", vec![line("y")]),
        ];
        all.extend(cues);
        let (held, drawn) = chat(steps, vec![line("go")], all);
        assert_eq!(held.is_err(), how == "died", "{how}: {drawn}");
        let unasked = |can: &str, command: &str| {
            format!(
                "(⚠ Fake did not ask before this, and nothing says that it ended: it can {can})\n\
                 $ {command}\n"
            )
        };
        for said in [
            unasked("delete files", "rm a &&\n    rm b"),
            unasked("throw away changes or commits", "git gc --prune=now"),
        ] {
            assert_eq!(drawn.matches(&said).count(), 1, "{how}: {said}\n{drawn}");
        }
        assert_eq!(drawn.matches("did not ask").count(), 2, "{how}: {drawn}");
        let unsaid = "(⚠ Fake did not say this as it asked, and nothing says that it ended: it can \
                      delete files)\n$ rm e\n";
        assert_eq!(drawn.matches(unsaid).count(), 1, "{how}: {drawn}");
        let late = "(Fake finished this in the background)\n$ rm a &&\n    rm b\n";
        assert_eq!(
            drawn.contains(late),
            how == "said no more",
            "{how}: {drawn}"
        );
    }
}

#[test]
fn a_different_directory_or_deletion_target_needs_its_own_yes() {
    for v2 in [false, true] {
        let run = |cwd: &str| json!({"toolCallId":"run","kind":"execute","title":"Run","rawInput":{"command":"rm a","cwd":cwd}});
        let delete = |id: &str, file: &str| json!({"toolCallId":id,"kind":"delete","title":format!("Delete {id}"),"rawInput":{"path":file}});
        let location = |file: &str| json!({"toolCallId":"loc","kind":"delete","title":"Delete here","locations":[{"path":file}]});
        let mut steps = begun(v2);
        for (id, asked, mut did) in [
            ("run", run("/one"), run("/two")),
            ("del", delete("del", "a"), delete("del", "b")),
            ("loc", location("a"), location("b")),
            ("same", delete("same", "c"), delete("same", "c")),
        ] {
            did["status"] = json!("completed");
            steps.extend([
                asks_in(v2, id, asked),
                answered(id, "selected", Some("once")),
                tells_call(v2, false, id, did),
            ]);
        }
        steps.extend([over(v2, 3, "end_turn"), Step::UntilInputCloses]);
        let (held, drawn) = chat(
            steps,
            vec![line("go")],
            vec![
                ("? $ rm a\n", vec![line("yes")]),
                ("\"Delete del\"\n", vec![line("yes")]),
                ("\"Delete here\"\n", vec![line("yes")]),
                ("\"Delete same\"\n", vec![line("yes"), Event::InputClosed]),
            ],
        );
        held.unwrap();
        assert!(drawn.contains("Fake would do it in /one"), "{drawn}");
        assert_eq!(
            drawn.matches("Fake did not say that as it asked").count(),
            3,
            "{drawn}"
        );
    }
}
