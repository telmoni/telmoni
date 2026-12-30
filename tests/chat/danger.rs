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
    assert_eq!(drawn.matches("did not ask before that").count(), 3);
    assert!(drawn.contains(loses), "{drawn}");
}
