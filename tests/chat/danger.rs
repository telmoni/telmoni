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
