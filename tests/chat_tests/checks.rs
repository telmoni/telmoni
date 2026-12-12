//! A check of a turn's changes inside a chat.

use super::*;

const CHECK_ASK: &str = "\nCheck that change against what the developer asked for. Report what \
    is wrong in it or missing from it: a mistake, something asked for and not done, something \
    it breaks. Leave out style, and what you would only have done differently.\n\n\
    Say first what you needed to run and could not, if anything: a test, say. Then end your \
    answer in this form, with nothing after it:\n\
    FINDING <number>: <file>:<line>: <what is wrong, and why> (<sure, likely or unsure>)\n\
    CHECK: <findings or none>\n\
    Give one FINDING line for each thing you report, numbered from 1. End with `CHECK: \
    findings`, or with `CHECK: none` when you report nothing.\n";

const AGAIN_ASK: &str = "\nFor each finding, say whether it is settled: by a fix that is right, \
    or by an answer that convinces you. A fix that is wrong, or that breaks something, leaves \
    its finding disputed. Raise nothing new.\n\n\
    Say first what you needed to run and could not, if anything. Then end your answer in this \
    form, with nothing after it:\n\
    SETTLED <number>: <why>\n\
    DISPUTED <number>: <what is still wrong, and why the fix or the answer does not settle it>\n\
    CHECK: <settled or disputed>\n\
    Give one line for each finding. End with `CHECK: settled` only when every finding is \
    settled, and with `CHECK: disputed` otherwise.\n";

// A check sends another agent the task, what was said and what the turns
// changed; what it finds goes to the working agent, which fixes it; and the
// checker, sent that answer and what changed, settles it: one line says so.
// Each agent receives what the person was shown and the record keeps.
#[test]
fn a_check_whose_finding_is_fixed_is_settled_in_one_line() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = wrote_two();
    writer.extend([
        keeping(&got("fix")),
        shell("printf 'three\\n' >a.txt"),
        chunk("Right.\nFIXED 1: a.txt says three now\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let settled = "Check by checker · Small: Fake fixed or answered its 1 finding, and it takes \
                   each as settled";
    let (held, drawn, hints, record) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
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
    assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
    let brief = format!(
        "{CHECK_HEAD}\n\
         The developer's opening message:\n\
         make a.txt say three\n\n\
         What was said in the chat, in order:\n\
         - The developer, to Fake: make a.txt say three\n\
         - Fake answered, in full:\n\
         It says two now.\n\n\
         The change to check: what differs now from before the first turn that changed a file \
         here.\n\
         \x20 changed  a.txt  +1 -1\n\
         diff --git a/a.txt b/a.txt\n\
         index 5626abf..f719efd 100644\n\
         --- a/a.txt\n\
         +++ b/a.txt\n\
         @@ -1 +1 @@\n\
         -one\n\
         +two\n\
         {CHECK_ASK}"
    );
    let again = format!(
        "{AGAIN_HEAD}\n\
         The developer's opening message:\n\
         make a.txt say three\n\n\
         What you found:\n\
         FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n\n\
         Fake answered:\n\
         Right.\n\
         FIXED 1: a.txt says three now\n\n\
         What changed in the files since your first look:\n\
         \x20 changed  a.txt  +1 -1\n\
         diff --git a/a.txt b/a.txt\n\
         index f719efd..2bdf67a 100644\n\
         --- a/a.txt\n\
         +++ b/a.txt\n\
         @@ -1 +1 @@\n\
         -two\n\
         +three\n\
         {AGAIN_ASK}"
    );
    // What each agent received is what was shown, and no more.
    assert_eq!(kept(&got("first")), [brief.as_str()]);
    assert_eq!(kept(&got("fix")), [TO_FIX]);
    assert_eq!(kept(&got("second")), [again.as_str()]);
    let sent = "Fake was sent what checker · Small found in its check, to fix or answer";
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             It says two now.\n\
             [checker · Small · review #1 · finished]\n\
             \x20 | FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n\
             \x20 | CHECK: findings\n\
             ({sent})\n\
             Right.\n\
             FIXED 1: a.txt says three now\n\
             [checker · Small · review #2 · finished]\n\
             \x20 | SETTLED 1: it says three\n\
             \x20 | CHECK: settled\n\
             ({settled})\n"
        )
    );
    assert_eq!(
        hints,
        format!(
            "{CHANGED}{}\
             (review #1 · checker · starting)\n\
             (review #1 · checker · Small · working)\n\
             {CHANGED}\
             (review #2 · checker · starting)\n\
             (review #2 · checker · Small · working)\n",
            preview(&brief)
        )
    );
    let rows = lines_of_record(&record);
    assert_eq!(rows.len(), 13, "{record}");
    let (first, second) = ("check of what the turns changed", "check, second look");
    assert_eq!(
        rows[4],
        json!({ "reviewRun": 1, "reviewAgent": "checker", "reviewTask": first,
            "reviewSent": brief })
    );
    assert_eq!(rows[6]["reviewEnd"], "finished");
    assert_eq!(
        rows[7],
        json!({ "by": "developer", "to": "fake", "text": TO_FIX, "told": sent,
            "snapshot": snapshot(&rows[3]) })
    );
    assert_eq!(rows[8]["by"], "fake");
    assert_ne!(snapshot(&rows[8]), snapshot(&rows[7]));
    assert_eq!(
        rows[9],
        json!({ "reviewRun": 2, "reviewAgent": "checker", "reviewTask": second,
            "reviewSent": again })
    );
    assert_eq!(rows[11]["reviewEnd"], "finished");
    assert_eq!(rows[12], json!({ "told": settled }));
}

/// [`look`], the checker answering only once `release`, a FIFO, is written.
fn look_once_released(kept: &std::path::Path, release: &std::path::Path, said: &str) -> Vec<Step> {
    let mut steps = opening_offering(offering("small", &[("small", "Small")]));
    steps.extend([
        keeping(kept),
        shell(&format!("read -r go <'{}'", release.display())),
        chunk(said),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    steps
}

/// What is shown once the checker's first look is at work.
const LOOKING: &str = "(review #1 · checker · Small · working)\n";

// A finding the working agent answers and the checker still disputes is set
// out for the developer with both reasons and the lines it names. A line
// typed while the check went is held and then not sent, and the developer's
// next message takes the checker's last word to the working agent.
#[test]
fn a_finding_still_disputed_is_set_out_for_the_developer() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    support::fifo(&got("release"));
    let disputed =
        "Check by checker · Small: 1 of its 1 finding still disputed after Fake's answer";
    let mut writer = wrote_two();
    writer.extend([
        keeping(&got("fix")),
        shell("printf '2\\n' >a.txt"),
        chunk("FIXED 1: it says 2 now\n"),
        done(4, "end_turn"),
        expect_all(&[
            r#""text":"do as it says""#,
            "review #2 answered, in full:",
            "DISPUTED 1: 2 is not three",
            disputed,
        ]),
        // What it found first came in a message of its own, and is not told again.
        shell(r#"case "$line" in *"review #1 answered"*) exit 11;; esac"#),
        chunk("ok"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![
                look_once_released(&got("first"), &got("release"), FOUND),
                look(
                    &got("second"),
                    "DISPUTED 1: 2 is not three\nCHECK: disputed\n",
                ),
            ],
            drawn: vec![then("ok\n", || vec![Event::InputClosed])],
            beside: vec![
                typing(CHANGED, "/check"),
                then(LOOKING, || {
                    let typed = Event::Edited("now add tests".to_owned(), None);
                    vec![line("/runs"), typed]
                }),
                then("(held until this check ends)\n", || {
                    std::fs::write(got("release"), b"go\n").unwrap();
                    Vec::new()
                }),
                typing("(yours to settle", "do as it says"),
            ],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(checkout.read("a.txt").unwrap(), "2\n");
    assert_eq!(kept(&got("fix")), [TO_FIX]);
    let again = &kept(&got("second"))[0];
    assert!(
        again.contains(
            "\nFake answered:\nFIXED 1: it says 2 now\n\n\
             What changed in the files since your first look:\n\
             \x20 changed  a.txt  +1 -1\n\
             diff --git a/a.txt b/a.txt\n\
             index f719efd..0cfbf08 100644\n\
             --- a/a.txt\n\
             +++ b/a.txt\n\
             @@ -1 +1 @@\n\
             -two\n\
             +2\n\n\
             For each finding, say whether it is settled"
        ),
        "{again}"
    );
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             It says two now.\n\
             [checker · Small · review #1 · finished]\n\
             \x20 | FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n\
             \x20 | CHECK: findings\n\
             (Fake was sent what checker · Small found in its check, to fix or answer)\n\
             FIXED 1: it says 2 now\n\
             [checker · Small · review #2 · finished]\n\
             \x20 | DISPUTED 1: 2 is not three\n\
             \x20 | CHECK: disputed\n\
             ({disputed})\n\
             (Fake was sent N characters to catch it up)\n\
             ok\n"
        )
    );
    let shown = hints.split_once(LOOKING).unwrap().1;
    assert_eq!(
        shown,
        format!(
            "Writer · Fake · waiting on a check  \n\
             #1 · checker · Small · working  check of what the turns changed\n\
             (held until this check ends)\n\
             {CHANGED}\
             (review #2 · checker · starting)\n\
             (review #2 · checker · Small · working)\n\
             Finding 1, as checker · Small put it:\n\
             \x20 | a.txt:1: says two, and the developer asked for three (sure)\n\
             a.txt, around line 1, as it is now:\n\
             \x20 |    1  2\n\
             Fake said it fixed that:\n\
             \x20 | it says 2 now\n\
             checker · Small then said:\n\
             \x20 | 2 is not three\n\
             (1 held message was not sent)\n\
             (yours to settle: your next message goes to Fake, with what checker · Small last \
             said)\n"
        )
    );
}

// A check whose checker fails, is cut short, or answers in no form the chat
// can read says the change was not checked, and one that reports nothing
// says so, though a tool call came before its verdict: in none of them is
// the working agent sent anything, and the developer's next message tells
// it how the check went.
#[test]
fn a_check_that_did_not_run_to_a_verdict_never_says_nothing_was_found() {
    let cut_short = |kept: &std::path::Path| {
        let mut steps = opening_offering(offering("small", &[("small", "Small")]));
        steps.extend([keeping(kept), chunk(FOUND), done(3, "max_tokens")]);
        steps.push(Step::UntilInputCloses);
        steps
    };
    let after_a_read = |kept: &std::path::Path| {
        let mut steps = opening_offering(offering("small", &[("small", "Small")]));
        steps.extend([
            keeping(kept),
            chunk("Let me read a.txt."),
            update(
                "tool_call",
                json!({ "toolCallId": "t1", "kind": "read", "title": "Read a.txt" }),
            ),
            chunk("CHECK: none\n"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        steps
    };
    type Look = Box<dyn Fn(&std::path::Path) -> Vec<Vec<Step>>>;
    let cases: [(Look, &str); 7] = [
        (
            Box::new(|_| vec![vec![Step::Exit(1)]]),
            "Check by checker: the change was not checked: its review ended as: failed \
             (reviewer disconnected)",
        ),
        (
            Box::new(|_| Vec::new()),
            "Check by checker: the change was not checked: its review did not start",
        ),
        (
            Box::new(|kept| vec![look(kept, "Looks fine to me.")]),
            "Check by checker · Small: the change was not checked: its answer gave no verdict \
             this chat can read",
        ),
        (
            Box::new(|kept| vec![look(kept, "FINDING 1: a.txt:1: wrong\nCHECK: none\n")]),
            "Check by checker · Small: the change was not checked: its answer gave no verdict \
             this chat can read",
        ),
        (
            Box::new(move |kept| vec![cut_short(kept)]),
            "Check by checker · Small: the change was not checked: its review ended as: \
             max_tokens",
        ),
        (
            Box::new(|kept| vec![look(kept, "All as asked.\nCHECK: none\n")]),
            "Check by checker · Small: it found nothing to report in what the turns changed \
             (1 file)",
        ),
        (
            Box::new(move |kept| vec![after_a_read(kept)]),
            "Check by checker · Small: it found nothing to report in what the turns changed \
             (1 file)",
        ),
    ];
    for (looks, outcome) in cases {
        let checkout = says_one();
        let mut writer = wrote_two();
        writer.extend([
            expect_all(&[r#""text":"next""#, outcome]),
            chunk("heard"),
            done(4, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let said: &'static str = Box::leak(format!("({outcome})\n").into_boxed_str());
        let (held, drawn, hints, record) = chat_checking(
            &checkout,
            writer,
            vec![line(ASKED)],
            Checking {
                looks: looks(&checkout.0.join("first")),
                drawn: vec![
                    typing(said, "next"),
                    then("heard\n", || vec![Event::InputClosed]),
                ],
                beside: vec![typing(CHANGED, "/check")],
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        // Nothing went to the working agent but the developer's own message.
        assert!(!drawn.contains("to fix or answer"), "{drawn}");
        assert!(!hints.contains("review #2"), "{hints}");
        let rows = lines_of_record(&record);
        assert!(rows.contains(&json!({ "told": outcome })), "{record}");
        assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
    }
}

// An interrupt while the checker looks stops the check and not the chat,
// and so does stopping its review by number; a second interrupt before it
// has stopped ends the chat. A look told to stop is not gone on with, though
// its answer had just come.
#[test]
fn a_check_is_stopped_before_the_chat_is() {
    let stopped = "Check by checker · Small: the change was not checked: its review was stopped";
    let waiting = |kept: &std::path::Path| {
        let mut steps = opening_offering(offering("small", &[("small", "Small")]));
        steps.extend([keeping(kept), Step::UntilInputCloses]);
        steps
    };
    let said: &'static str = Box::leak(format!("({stopped})\n").into_boxed_str());
    for (stops, stopping) in [
        (
            Event::Interrupt,
            "(stopping this check; interrupt again to end the chat)\n",
        ),
        (line("/stop 1"), "(stopping review 1)\n"),
    ] {
        let checkout = says_one();
        let mut writer = wrote_two();
        writer.extend(telling_if_sent(4));
        let stops = std::cell::Cell::new(Some(stops));
        let (held, drawn, hints, _) = chat_checking(
            &checkout,
            writer,
            vec![line(ASKED)],
            Checking {
                looks: vec![waiting(&checkout.0.join("first"))],
                drawn: vec![then(said, || vec![Event::InputClosed])],
                beside: vec![
                    typing(CHANGED, "/check"),
                    then(LOOKING, || vec![stops.take().unwrap()]),
                ],
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        assert!(
            format!("{drawn}{hints}").contains(stopping),
            "{drawn}{hints}"
        );
        assert!(
            drawn.contains("[checker · Small · review #1 · stopped]\n"),
            "{drawn}"
        );
        assert!(!drawn.contains("SENT"), "{drawn}");
    }
    // Twice, before the look has stopped: the chat ends.
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.extend(telling_if_sent(4));
    let (held, drawn, _, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![waiting(&checkout.0.join("first"))],
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                then(LOOKING, || {
                    vec![Event::Interrupt, Event::Interrupt, read_on()]
                }),
            ],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        drawn.ends_with("(stopping this check; interrupt again to end the chat)\n"),
        "{drawn}"
    );
    // Told to stop between its answer and its end: what it found goes nowhere.
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.extend(telling_if_sent(4));
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&checkout.0.join("first"), FOUND)],
            drawn: vec![then(said, || vec![Event::InputClosed])],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |_| "yes",
            before_end: vec![line("/stop 1")],
        },
    );
    held.unwrap();
    assert!(hints.contains("(stopping review 1)\n"), "{hints}");
    assert!(
        drawn.contains("[checker · Small · review #1 · finished]\n"),
        "{drawn}"
    );
    assert!(!drawn.contains("SENT"), "{drawn}");
}

// A check starts only if the files are still as its brief was shown to say:
// one typed during a turn waits for the turn, and files that change before
// the yes start nothing, the change said.
#[test]
fn a_check_does_not_start_on_files_that_changed_after_they_were_shown() {
    let checkout = says_one();
    let release = checkout.0.join("release");
    support::fifo(&release);
    let mut writer = opening();
    writer.extend([
        prompt(ASKED),
        chunk("Working.\n"),
        shell(&format!("read -r go <'{}'", release.display())),
        shell("printf 'two\\n' >a.txt"),
        chunk("It says two now."),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: vec![typing("Working.\n", "/check")],
            beside: vec![
                then("(held until this turn ends)\n", || {
                    std::fs::write(&release, b"go\n").unwrap();
                    Vec::new()
                }),
                then("(the check did not start", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| {
                checkout.write("a.txt", "four\n");
                "yes"
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(
        drawn,
        "Fake 1.0\n\
         Working.\n\
         It says two now.\n\
         (Files here changed outside any agent's turn, by the developer or a program of \
         theirs: changed a.txt)\n"
    );
    assert!(
        hints.starts_with(&format!(
            "(held until this turn ends)\n{CHANGED}Check with checker\n"
        )),
        "{hints}"
    );
    assert!(
        hints.ends_with(
            "no starts nothing\n\
             (the check did not start: the files changed after you were shown what would be \
             sent; /check shows them as they are now)\n"
        ),
        "{hints}"
    );
}

// A check waiting for its yes is listed as a check, not as a review.
#[test]
fn a_check_waiting_for_its_yes_is_listed_as_one() {
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                typing("no starts nothing\n", "/runs"),
                then("(check declined)\n", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| "no",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        hints.contains("\nCheck · checker · needs approval  check of what the turns changed\n"),
        "{hints}"
    );
}

// A check is another agent's look at what the turns changed: it is refused
// for the working agent, for a name that is no one agent's, and while no
// turn's change stands; a no starts nothing.
#[test]
fn a_check_with_nothing_or_nobody_to_check_is_refused() {
    let checkout = says_one();
    let mut writer = opening();
    writer.extend([
        prompt("go"),
        shell("printf 'two\\n' >a.txt"),
        done(3, "end_turn"),
        prompt("back"),
        shell("printf 'one\\n' >a.txt"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, record) = chat_checking(
        &checkout,
        writer,
        vec![
            line("/check fake"),
            line("/check nobody"),
            line("/check"),
            line("go"),
        ],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check checker"),
                typing("(check declined)\n", "back"),
                typing(CHANGED, "/check"),
                then("as they were before them: nothing to check)\n", || {
                    vec![Event::InputClosed]
                }),
            ],
            answer: &mut |_| "no",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\n");
    let (before, after) = hints.split_once("Check with checker\n").unwrap();
    assert_eq!(
        before,
        format!(
            "(a check is another agent's look: Fake is the one working)\n\
             (no unique added agent by that name; use its full id)\n\
             (no turn in this chat has changed a file that a snapshot covers: nothing to check)\n\
             {CHANGED}"
        )
    );
    assert!(
        after.ends_with(&format!(
            "no starts nothing\n\
             (check declined)\n\
             {CHANGED}\
             (the files the turns changed are as they were before them: nothing to check)\n"
        )),
        "{after}"
    );
    assert!(!record.contains("reviewRun"), "{record}");

    // Where no snapshot is kept, nothing says what the turns changed.
    let plain = Checkout::plain();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let no_tree = "(no snapshot of the files here: this folder is not in a Git working tree)\n";
    let (held, _, hints, _) = chat_checking(
        &plain,
        writer,
        vec![line("/check")],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![then(no_tree, || vec![Event::InputClosed])],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(hints, no_tree);

    // No other agent, or several, or nobody at a prompt to say yes.
    let alone = says_one();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_in(
        &alone,
        writer,
        vec![
            typing("> ", "/check"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        hints,
        "> (a check is another agent's look, and you have added no other: telmoni agent add \
         <ID> adds one)\n> "
    );
    let among = says_one();
    let mut writer = opening();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_in_among(
        &among,
        writer,
        vec![("one-acp", "One", Vec::new()), ("two", "Two", Vec::new())],
        vec![
            typing("> ", "/check"),
            typing("> ", "/check one"),
            then("> ", || vec![Event::InputClosed]),
        ],
    );
    held.unwrap();
    assert_eq!(
        hints,
        "> (name the agent that checks, as /check <agent>: one, two)\n\
         > (starting a check requires approval at an interactive chat prompt)\n> "
    );
}

// What a check covers is what the turns changed, as those files are now: a
// file the developer alone changed is no part of it, and what they changed
// in a turn's file is.
#[test]
fn a_check_covers_the_files_the_turns_changed_as_they_are_now() {
    let checkout = says_one();
    let got = checkout.0.join("first");
    let mut writer = wrote_two();
    writer.push(Step::UntilInputCloses);
    let (held, _, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                then(CHANGED, || {
                    checkout.write("other.txt", "theirs\n");
                    checkout.write("a.txt", "two\nmore\n");
                    vec![line("/check")]
                }),
                then("(check declined)\n", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| "no",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(!got.exists());
    let change = "  | The change to check: what differs now from before the first turn that \
                  changed a file here.\n\
                  \x20 |   changed  a.txt  +2 -1\n\
                  \x20 | diff --git a/a.txt b/a.txt\n\
                  \x20 | index 5626abf..2312e0b 100644\n\
                  \x20 | --- a/a.txt\n\
                  \x20 | +++ b/a.txt\n\
                  \x20 | @@ -1 +1,2 @@\n\
                  \x20 | -one\n\
                  \x20 | +two\n\
                  \x20 | +more\n\
                  \x20 | \n\
                  \x20 | Check that change against what the developer asked for.";
    assert!(hints.contains(change), "{hints}");
    // What the developer did is told as theirs, and is in no patch.
    assert!(
        hints.contains(
            "  | - Files here changed outside any agent's turn, by the developer or a program \
             of theirs: changed a.txt, added other.txt\n"
        ),
        "{hints}"
    );
    assert!(!hints.contains("b/other.txt"), "{hints}");
}

// An agent that has not been caught up is sent what a check found only on
// a yes, with what it missed shown first: a no sends nothing, and the check
// ends there, said as not finished.
#[test]
fn an_agent_not_yet_caught_up_is_sent_what_a_check_found_only_on_a_yes() {
    for send in ["yes", "no", "/quit"] {
        let checkout = says_one();
        let got = |name: &str| checkout.0.join(name);
        let mut first = wrote_two();
        first.push(Step::UntilInputCloses);
        let (held, _, _, _) = chat_in(
            &checkout,
            first,
            vec![typing("> ", ASKED), then("> ", || vec![Event::InputClosed])],
        );
        held.unwrap();

        let mut writer = opening();
        writer.extend([
            keeping(&got("fix")),
            shell("printf 'three\\n' >a.txt"),
            chunk("FIXED 1: a.txt says three now\n"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let unsent =
            "(Check by checker · Small not finished: what it found was not sent to Fake)\n";
        let asked = std::cell::Cell::new(0);
        let (held, drawn, hints, _) = chat_checking(
            &checkout,
            writer,
            vec![line("/check")],
            Checking {
                looks: vec![
                    look(&got("first"), FOUND),
                    look(&got("second"), "SETTLED 1: it says three\nCHECK: settled\n"),
                ],
                drawn: if send == "yes" {
                    vec![then("each as settled)\n", || vec![Event::InputClosed])]
                } else if send == "/quit" {
                    Vec::new()
                } else {
                    vec![
                        typing(unsent, "next"),
                        then("(nothing was sent; still Fake)\n", || {
                            vec![Event::InputClosed]
                        }),
                    ]
                },
                beside: Vec::new(),
                answer: &mut |_| {
                    asked.set(asked.get() + 1);
                    // The check is started, and then what it found is sent or not.
                    if asked.get() == 1 { "yes" } else { send }
                },
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        assert!(
            hints
                .contains("Before what the check found, Fake would be sent this to catch it up:\n"),
            "{hints}"
        );
        assert!(
            hints.contains(
                "? Send it to Fake? yes sends it with what the check found; no sends nothing\n"
            ),
            "{hints}"
        );
        if send == "/quit" {
            // Leaving at the question ends the check with it, and then the chat.
            assert!(!got("fix").exists());
            assert_eq!(asked.get(), 2);
            assert!(
                hints.ends_with("(the message shown for a yes was not sent)\n"),
                "{hints}"
            );
            assert!(drawn.ends_with(unsent), "{drawn}");
            continue;
        }
        if send == "no" {
            assert!(!got("fix").exists());
            assert!(
                drawn.ends_with(&format!(
                    "(nothing was sent; still Fake)\n{unsent}(nothing was sent; still Fake)\n"
                )),
                "{drawn}"
            );
            assert_eq!(checkout.read("a.txt").unwrap(), "two\n");
            // Not sent, what it found is still among what Fake has missed.
            assert_eq!(asked.get(), 3);
            let before = "Before your message, Fake would be sent this to catch it up:\n";
            let missed = hints.split_once(before).unwrap().1;
            for told in [
                "not yours. The developer's message follows this note.)\n",
                "  | - checker · Small · review #1 answered, in full:\n",
                "  | FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n",
                "  | - Check by checker · Small not finished: what it found was not sent to Fake\n",
            ] {
                assert!(missed.contains(told), "{missed}");
            }
            continue;
        }
        assert_eq!(asked.get(), 2);
        let sent = kept(&got("fix"));
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert!(
            sent[0].contains("- Fake answered, in full:\nIt says two now.\n"),
            "{sent:?}"
        );
        // What was found is in the message, and not in what catches it up,
        // which says whose message follows it.
        assert!(!sent[0].contains("FINDING 1"), "{sent:?}");
        assert!(
            sent[0].contains("not yours. What a check found follows this note.)\n"),
            "{sent:?}"
        );
        assert_eq!(sent[1], TO_FIX);
        assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
    }
}

// A check that must ask before it sends what it found is not cut off by a
// chat that waits for it to leave: the question is asked and the check goes
// on from the answer. Where the input has closed nobody is left to answer,
// and the check ends there, said as not finished.
#[test]
fn a_check_that_asks_before_it_sends_what_it_found_is_not_cut_off() {
    let question = "? Send it to Fake? yes sends it with what the check found; no sends nothing\n";
    let unsent = "(Check by checker · Small not finished: what it found was not sent to Fake)\n";
    // A chat reopened: its working agent has not been caught up.
    let reopened = || {
        let checkout = says_one();
        let mut first = wrote_two();
        first.push(Step::UntilInputCloses);
        let (held, _, _, _) = chat_in(
            &checkout,
            first,
            vec![typing("> ", ASKED), then("> ", || vec![Event::InputClosed])],
        );
        held.unwrap();
        checkout
    };
    let fixing = |kept: &std::path::Path| {
        let mut writer = opening();
        writer.extend([
            keeping(kept),
            shell("printf 'three\\n' >a.txt"),
            chunk("FIXED 1: a.txt says three now\n"),
            done(3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        writer
    };

    for send in ["yes", "no"] {
        let checkout = reopened();
        let got = |name: &str| checkout.0.join(name);
        support::fifo(&got("release"));
        let asked = std::cell::Cell::new(0);
        let (held, drawn, hints, _) = chat_checking(
            &checkout,
            fixing(&got("fix")),
            vec![line("/check")],
            Checking {
                looks: vec![
                    look_once_released(&got("first"), &got("release"), FOUND),
                    look(&got("second"), "SETTLED 1: it says three\nCHECK: settled\n"),
                ],
                drawn: Vec::new(),
                beside: vec![
                    typing(LOOKING, "/quit"),
                    then("(the chat ends after this check)\n", || {
                        std::fs::write(got("release"), b"go\n").unwrap();
                        Vec::new()
                    }),
                ],
                answer: &mut |question| {
                    if question == "wait or stop? " {
                        return "wait";
                    }
                    asked.set(asked.get() + 1);
                    // The check is started, and then what it found is sent or not.
                    if asked.get() == 1 { "yes" } else { send }
                },
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        assert!(hints.contains(question), "{hints}");
        assert_eq!(asked.get(), 2, "{hints}");
        if send == "yes" {
            assert_eq!(kept(&got("fix")).last().unwrap(), TO_FIX);
            assert!(drawn.ends_with(SETTLED), "{drawn}");
            assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
        } else {
            assert!(!got("fix").exists());
            assert!(drawn.ends_with(unsent), "{drawn}");
        }
    }

    // The input closes while the checker looks.
    let checkout = reopened();
    let got = |name: &str| checkout.0.join(name);
    let (held, drawn, hints, record) = chat_checking(
        &checkout,
        fixing(&got("fix")),
        vec![line("/check")],
        Checking {
            looks: vec![look(&got("first"), FOUND)],
            drawn: Vec::new(),
            beside: Vec::new(),
            answer: &mut |_| "yes",
            before_end: vec![Event::InputClosed],
        },
    );
    held.unwrap();
    assert!(hints.ends_with(question), "{hints}");
    assert!(!got("fix").exists());
    assert!(drawn.ends_with(unsent), "{drawn}");
    let rows = lines_of_record(&record);
    let told = json!({ "told": unsent.trim_end().trim_matches(['(', ')']) });
    assert_eq!(rows.last(), Some(&told), "{record}");
}

// A check asked for while a change of model settles waits as any line does:
// what it would send is put together once the message that went with the
// change has had its turn.
#[test]
fn a_check_asked_for_while_a_model_is_changed_waits_as_any_line_does() {
    let checkout = says_one();
    let models = [("alpha", "Alpha"), ("beta", "Beta")];
    let mut writer = opening_offering(offering("alpha", &models));
    writer.extend([
        prompt(ASKED),
        shell("printf 'two\\n' >a.txt"),
        chunk("It says two now."),
        done(3, "end_turn"),
        expect_all(&[
            r#""method":"session/set_config_option""#,
            r#""value":"beta""#,
        ]),
        Step::Send(json!({ "jsonrpc": "2.0", "id": 4,
            "result": { "configOptions": offering("beta", &models) } })),
        prompt("and b.txt"),
        shell("printf 'b\\n' >b.txt"),
        chunk("Added."),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                then(CHANGED, || vec![line("/beta and b.txt"), line("/check")]),
                then("(check declined)\n", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| "no",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert_eq!(drawn, "Fake 1.0\nIt says two now.\n(model: Beta)\nAdded.\n");
    // The turn that followed the change is part of what was shown.
    assert!(
        hints.contains("  | diff --git a/b.txt b/b.txt\n"),
        "{hints}"
    );
}

/// A look that waits to be stopped, having kept what it was asked in `kept`.
fn look_until_stopped(kept: &std::path::Path) -> Vec<Step> {
    let mut steps = opening_offering(offering("small", &[("small", "Small")]));
    steps.extend([keeping(kept), Step::UntilInputCloses]);
    steps
}

/// A second look that takes the one finding of [`FOUND`] as settled.
fn settles(kept: &std::path::Path) -> Vec<Step> {
    look(kept, "SETTLED 1: it says three\nCHECK: settled\n")
}

/// What a line the chat draws in brackets says, as the record keeps it and
/// an agent is told it.
fn told_of(drawn: &str) -> &str {
    let said = drawn.strip_prefix('(');
    said.and_then(|said| said.strip_suffix(")\n")).unwrap()
}

/// What is drawn when the working agent's turn on a check's findings does
/// not run to its end.
const EARLY: &str =
    "(Check by checker · Small not finished: Fake's turn on what it found ended early)\n";

// Leaving while a check goes asks whether to wait for it or to stop it, the
// check named as what is going: waited for, it runs to its end first, and
// stopped, at a look or in the working agent's turn, it says it did not.
#[test]
fn leaving_during_a_check_waits_for_it_or_stops_it() {
    let going = "? Still going: this check. wait ends the chat when that has finished; stop \
                 stops it first\n";
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    support::fifo(&got("release"));
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        fixes(
            "FIXED 1: a.txt says three now\n",
            vec![Step::UntilInputCloses],
        ),
        vec![line(ASKED)],
        Checking {
            looks: vec![
                look_once_released(&got("first"), &got("release"), FOUND),
                settles(&got("second")),
            ],
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                typing(LOOKING, "/quit"),
                then("(the chat ends after this check)\n", || {
                    std::fs::write(got("release"), b"go\n").unwrap();
                    Vec::new()
                }),
            ],
            answer: &mut |asked| {
                if asked == "wait or stop? " {
                    "wait"
                } else {
                    "yes"
                }
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        hints.contains(&format!("{going}(the chat ends after this check)\n")),
        "{hints}"
    );
    assert!(drawn.ends_with(SETTLED), "{drawn}");
    assert_eq!(checkout.read("a.txt").unwrap(), "three\n");

    // Stopped while its checker looks.
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.extend(telling_if_sent(4));
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look_until_stopped(&checkout.0.join("first"))],
            drawn: Vec::new(),
            beside: vec![typing(CHANGED, "/check"), typing(LOOKING, "/quit")],
            answer: &mut |asked| {
                if asked == "wait or stop? " {
                    "stop"
                } else {
                    "yes"
                }
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        hints.ends_with(&format!(
            "{going}(stopping this check; the chat ends after)\n"
        )),
        "{hints}"
    );
    assert!(
        drawn.ends_with(
            "[checker · Small · review #1 · stopped]\n\
             (Check by checker · Small: the change was not checked: its review was stopped)\n"
        ),
        "{drawn}"
    );

    // Stopped in the working agent's turn on what was found.
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.extend([
        expect(r#""text":"Check by checker · Small: fix or answer its "#),
        chunk("Looking.\n"),
        expect(r#""method":"session/cancel""#),
        done(4, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&checkout.0.join("first"), FOUND)],
            drawn: vec![typing("Looking.\n", "/quit")],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |asked| {
                if asked == "wait or stop? " {
                    "stop"
                } else {
                    "yes"
                }
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        hints.ends_with(&format!(
            "{going}(stopping this check; the chat ends after)\n"
        )),
        "{hints}"
    );
    assert!(drawn.ends_with(EARLY), "{drawn}");
    assert!(!hints.contains("review #2"), "{hints}");
}

// The working agent's turn on what a check found, stopped or failed or cut
// short, ends the check: its checker does not look again at half an answer,
// and the next message tells the agent the check was not finished.
#[test]
fn a_check_ends_where_the_working_agents_turn_on_it_does_not_finish() {
    let failed = Step::Send(json!({ "jsonrpc": "2.0", "id": 4,
        "error": { "code": -32603, "message": "over its limit" } }));
    for (interrupt, ends) in [
        (true, done(4, "cancelled")),
        (true, done(4, "end_turn")),
        (false, failed),
        (false, done(4, "max_tokens")),
    ] {
        let checkout = says_one();
        let mut writer = wrote_two();
        writer.extend([
            expect(r#""text":"Check by checker · Small: fix or answer its "#),
            shell("printf 'three\\n' >a.txt"),
            chunk("FIXED 1: a.txt says three now\n"),
        ]);
        if interrupt {
            writer.push(expect(r#""method":"session/cancel""#));
        }
        writer.extend([
            ends,
            expect_all(&[r#""text":"next""#, told_of(EARLY)]),
            chunk("heard"),
            done(5, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let mut drawn = vec![
            typing(EARLY, "next"),
            then("heard\n", || vec![Event::InputClosed]),
        ];
        if interrupt {
            drawn.insert(
                0,
                then("FIXED 1: a.txt says three now\n", || vec![Event::Interrupt]),
            );
        }
        let (held, drawn, hints, record) = chat_checking(
            &checkout,
            writer,
            vec![line(ASKED)],
            Checking {
                looks: vec![look(&checkout.0.join("first"), FOUND)],
                drawn,
                beside: vec![typing(CHANGED, "/check")],
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        assert!(!hints.contains("review #2"), "{hints}");
        assert!(!record.contains("second look"), "{record}");
        assert_eq!(drawn.matches(EARLY).count(), 1, "{drawn}");
    }
}

// A second look that fails, is stopped, does not start, or answers in no
// form the chat can read leaves the check not finished, and never settled:
// so does a verdict its own lines contradict, or a dispute it gives no
// reason for. One that settles each finding in the form asked is taken so,
// whatever it says around that.
#[test]
fn a_second_look_that_gives_no_verdict_settles_nothing() {
    const UNREAD: &str = "Check by checker · Small not finished: its second look gave no \
        verdict this chat can read";
    type Second = Box<dyn Fn(&std::path::Path) -> Option<Vec<Step>>>;
    let said = |said: &'static str| -> Second { Box::new(move |kept| Some(look(kept, said))) };
    let cases: [(Second, bool, &str); 9] = [
        (
            Box::new(|_| Some(vec![Step::Exit(1)])),
            false,
            "Check by checker · Small not finished: its second look ended as: failed (reviewer \
             disconnected); Fake's answer to its 1 finding stands unread",
        ),
        (
            Box::new(|kept| Some(look_until_stopped(kept))),
            true,
            "Check by checker · Small not finished: its second look was stopped; Fake's answer \
             to its 1 finding stands unread",
        ),
        (
            Box::new(|_| None),
            false,
            "Check by checker · Small not finished: its second look did not start",
        ),
        (said("SETTLED 1: it says three\n"), false, UNREAD),
        (said("It all looks right now.\n"), false, UNREAD),
        (
            said("DISPUTED 1: it still says two\nCHECK: settled\n"),
            false,
            UNREAD,
        ),
        (said("CHECK: disputed\n"), false, UNREAD),
        (said("CHECK: settled\n"), false, UNREAD),
        (
            said("Read it again.\n\n- **SETTLED 1:** it says three\n\n**CHECK: settled.**\n"),
            false,
            told_of(SETTLED),
        ),
    ];
    for (second, stops, outcome) in cases {
        let checkout = says_one();
        let got = |name: &str| checkout.0.join(name);
        let mut looks = vec![look(&got("first"), FOUND)];
        looks.extend(second(&got("second")));
        let shown: &'static str = Box::leak(format!("({outcome})\n").into_boxed_str());
        let mut beside = vec![typing(CHANGED, "/check")];
        if stops {
            beside.push(then("(review #2 · checker · Small · working)\n", || {
                vec![Event::Interrupt]
            }));
        }
        let (held, drawn, _, record) = chat_checking(
            &checkout,
            fixes(
                "FIXED 1: a.txt says three now\n",
                vec![
                    expect_all(&[r#""text":"next""#, outcome]),
                    chunk("heard"),
                    done(5, "end_turn"),
                    Step::UntilInputCloses,
                ],
            ),
            vec![line(ASKED)],
            Checking {
                looks,
                drawn: vec![
                    typing(shown, "next"),
                    then("heard\n", || vec![Event::InputClosed]),
                ],
                beside,
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        assert_eq!(drawn.matches("(Check by ").count(), 1, "{drawn}");
        let rows = lines_of_record(&record);
        assert!(rows.contains(&json!({ "told": outcome })), "{record}");
        // What the working agent did stands, checked again or not.
        assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
    }
}

// A checker that lists more findings than are passed on has the first of
// them passed on, which is said. The ones the working agent marked no
// answer to, and the ones the second look said no more of, are set out so.
#[test]
fn the_findings_passed_on_are_capped_and_each_is_set_out_as_it_stands() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    let mut found = String::new();
    for number in 1..=21 {
        found.push_str(&format!(
            "FINDING {number}: a.txt:{number}: thing {number} (likely)\n"
        ));
    }
    found.push_str("CHECK: findings\n");
    let mut writer = wrote_two();
    writer.extend([
        keeping(&got("fix")),
        chunk("FIXED 2: done\nANSWER 3: it stands\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![
                look(&got("first"), &found),
                look(
                    &got("second"),
                    "SETTLED 2: yes\nDISPUTED 3: it does not\nCHECK: disputed\n",
                ),
            ],
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                then("(yours to settle", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        drawn.contains("(check: checker · Small listed 21 findings: the first 20 are passed on)\n"),
        "{drawn}"
    );
    let sent = &kept(&got("fix"))[0];
    assert!(
        sent.starts_with("Check by checker · Small: fix or answer its 20 findings\n"),
        "{sent}"
    );
    assert!(
        sent.contains("\nFINDING 20: a.txt:20: thing 20 (likely)\n\nFor each"),
        "{sent}"
    );
    let again = &kept(&got("second"))[0];
    assert!(again.contains("\nFINDING 20: a.txt:20: thing 20 (likely)\n\nFake answered:\n"));
    assert!(
        again.contains(
            "\nWhat changed in the files since your first look:\nNo file has changed.\n\n\
             For each finding, say whether it is settled"
        ),
        "{again}"
    );
    assert!(
        !format!("{sent}{again}").contains("thing 21"),
        "{sent}{again}"
    );
    assert!(
        drawn.ends_with(
            "(Check by checker · Small: 19 of its 20 findings still disputed after Fake's \
             answer)\n"
        ),
        "{drawn}"
    );
    // The one it settled is not set out; each other is, as far as it was answered.
    assert!(!hints.contains("Finding 2, as"), "{hints}");
    assert!(
        hints.contains(
            "Finding 1, as checker · Small put it:\n\
             \x20 | a.txt:1: thing 1 (likely)\n\
             a.txt, around line 1, as it is now:\n\
             \x20 |    1  two\n\
             Fake marked no answer to it.\n\
             checker · Small said no more of it.\n\
             Finding 3, as checker · Small put it:\n\
             \x20 | a.txt:3: thing 3 (likely)\n\
             Fake answered:\n\
             \x20 | it stands\n\
             checker · Small then said:\n\
             \x20 | it does not\n\
             Finding 4, as checker · Small put it:\n"
        ),
        "{hints}"
    );
}

// A check asked for while one goes waits for it, as a message typed during
// the working agent's turn on what was found does. The second is shown what
// the first came to, told as the chat tells it, and the change of every
// turn so far.
#[test]
fn a_second_check_waits_for_the_first_and_is_told_how_it_went() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    support::fifo(&got("release"));
    let mut writer = wrote_two();
    writer.extend([
        expect(r#""text":"Check by checker · Small: fix or answer its "#),
        chunk("Right.\n"),
        shell(&format!("read -r go <'{}'", got("release").display())),
        shell("printf 'three\\n' >a.txt"),
        chunk("FIXED 1: a.txt says three now\n"),
        done(4, "end_turn"),
        expect_all(&[r#""text":"and b""#, told_of(SETTLED)]),
        chunk("heard"),
        done(5, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&got("first"), FOUND), settles(&got("second"))],
            drawn: vec![
                then("Right.\n", || {
                    let typed = Event::Edited("and b".to_owned(), None);
                    vec![line("/runs"), line("/check"), typed]
                }),
                then("heard\n", || vec![Event::InputClosed]),
            ],
            beside: vec![
                typing(CHANGED, "/check"),
                then(
                    "(held until this check ends)\n(held until this check ends)\n",
                    || {
                        std::fs::write(got("release"), b"go\n").unwrap();
                        Vec::new()
                    },
                ),
            ],
            answer: &mut {
                let mut asked = 0;
                move |_| {
                    asked += 1;
                    if asked == 1 { "yes" } else { "no" }
                }
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    // The turn is named by the first line of what the check sent.
    assert!(
        hints.contains(
            "Writer · Fake · working  Check by checker · Small: fix or answer its 1 finding\n\
             #1 · checker · Small · finished  check of what the turns changed\n\
             (held until this check ends)\n"
        ),
        "{hints}"
    );
    let second = hints.rsplit_once("Check with checker\n").unwrap().1;
    let brief = format!(
        "{CHECK_HEAD}\n\
         The developer's opening message:\n\
         make a.txt say three\n\n\
         What was said in the chat, in order:\n\
         - The developer, to Fake: make a.txt say three\n\
         - Fake answered, beginning: It says two now.\n\
         - checker · Small · review #1 answered, beginning: Review question: check of what the \
         turns changed\n\
         finished\n\
         FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n\
         CHECK: findings\n\
         - Fake was sent what checker · Small found in its check, to fix or answer\n\
         - Fake answered, beginning: Right.\n\
         - checker · Small · review #2 answered, in full:\n\
         Review question: check, second look\n\
         finished\n\
         SETTLED 1: it says three\n\
         CHECK: settled\n\
         - Check by checker · Small: Fake fixed or answered its 1 finding, and it takes each as \
         settled\n\n\
         The change to check: what differs now from before the first turn that changed a file \
         here.\n\
         \x20 changed  a.txt  +1 -1\n\
         diff --git a/a.txt b/a.txt\n\
         index 5626abf..2bdf67a 100644\n\
         --- a/a.txt\n\
         +++ b/a.txt\n\
         @@ -1 +1 @@\n\
         -one\n\
         +three\n\
         {CHECK_ASK}"
    );
    let shown = preview(&brief);
    let shown = shown.strip_prefix("Check with checker\n").unwrap();
    assert_eq!(second, format!("{shown}(check declined)\n"));
}

// A question the working agent asks in its turn on what a check found is
// the person's to answer, as in any turn, and the check goes on from there.
#[test]
fn a_question_asked_in_the_turn_on_what_a_check_found_is_answered() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = wrote_two();
    writer.extend([
        expect(r#""text":"Check by checker · Small: fix or answer its "#),
        permission("p1", "Write a.txt"),
        expect_all(&[r#""id":"p1""#, r#""optionId":"allow""#]),
        shell("printf 'three\\n' >a.txt"),
        chunk("FIXED 1: a.txt says three now\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, _, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&got("first"), FOUND), settles(&got("second"))],
            drawn: vec![then(SETTLED, || vec![Event::InputClosed])],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |asked| if asked == "choice? " { "1" } else { "yes" },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(drawn.ends_with(SETTLED), "{drawn}");
    assert_eq!(checkout.read("a.txt").unwrap(), "three\n");
}

// A check that cannot take a snapshot of the files does not go on: none at
// the yes starts nothing, and none after the working agent's turn sends the
// checker no second look at files nothing says the state of.
#[test]
fn a_check_does_not_go_on_without_a_snapshot_of_the_files() {
    const LARGE: &str = "the files here are more than 256 MiB together";
    let grow = |checkout: &Checkout| {
        let made = std::fs::File::create(checkout.work().join("large.bin")).unwrap();
        made.set_len((1 << 28) + 1).unwrap();
    };
    let checkout = says_one();
    let mut writer = wrote_two();
    writer.extend(telling_if_sent(4));
    let (held, drawn, hints, record) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                then("(the check did not start", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| {
                grow(&checkout);
                "yes"
            },
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(
        hints.ends_with(&format!(
            "(the check did not start: no snapshot of the files here could be taken: {LARGE})\n"
        )),
        "{hints}"
    );
    assert!(!drawn.contains("SENT"), "{drawn}");
    assert!(!record.contains("reviewRun"), "{record}");

    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    support::fifo(&got("release"));
    let mut writer = wrote_two();
    writer.extend([
        expect(r#""text":"Check by checker · Small: fix or answer its "#),
        chunk("Right.\n"),
        shell(&format!("read -r go <'{}'", got("release").display())),
        chunk("FIXED 1: a.txt says three now\n"),
        done(4, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let unseen = format!(
        "(Check by checker · Small not finished: no snapshot of the files could be taken after \
         Fake's turn: {LARGE})\n"
    );
    let unseen: &'static str = Box::leak(unseen.into_boxed_str());
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&got("first"), FOUND)],
            drawn: vec![
                then("Right.\n", || {
                    grow(&checkout);
                    std::fs::write(got("release"), b"go\n").unwrap();
                    Vec::new()
                }),
                then(unseen, || vec![Event::InputClosed]),
            ],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    assert!(drawn.ends_with(unseen), "{drawn}");
    assert!(!hints.contains("review #2"), "{hints}");
}

// A check's verdict is of the files as its checker saw them. Where they
// changed while it looked, or no snapshot can say whether they did, the
// line that ends the check says so after what changed is told, and lines
// set out for a dispute are said to be as the checker saw them.
#[test]
fn a_check_says_when_the_files_changed_while_its_checker_looked() {
    const OUTSIDE: &str =
        "Files here changed outside any agent's turn, by the developer or a program of theirs";
    const LARGE: &str = "the files here are more than 256 MiB together";

    /// A check whose first look reports nothing, `meanwhile` done while it
    /// looks: what the chat drew, and what the working agent is sent next.
    fn first_look(meanwhile: &dyn Fn(&Checkout)) -> (String, Vec<String>) {
        let checkout = says_one();
        let got = |name: &str| checkout.0.join(name);
        support::fifo(&got("release"));
        let mut writer = wrote_two();
        writer.extend([
            keeping(&got("next")),
            chunk("heard"),
            done(4, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let (held, drawn, _, _) = chat_checking(
            &checkout,
            writer,
            vec![line(ASKED)],
            Checking {
                looks: vec![look_once_released(
                    &got("first"),
                    &got("release"),
                    "CHECK: none\n",
                )],
                drawn: vec![
                    typing(
                        "nothing to report in what the turns changed (1 file)",
                        "next",
                    ),
                    then("heard\n", || vec![Event::InputClosed]),
                ],
                beside: vec![
                    typing(CHANGED, "/check"),
                    then(LOOKING, || {
                        meanwhile(&checkout);
                        std::fs::write(got("release"), b"go\n").unwrap();
                        Vec::new()
                    }),
                ],
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        (counted(&drawn), kept(&got("next")))
    }

    /// A check whose working agent makes `a.txt` say `fix` and says `said`,
    /// and whose second look answers `verdict`, `meanwhile` done while it
    /// looks: what the chat drew and showed beside that, to its end once
    /// `last` is drawn.
    fn second_look(
        (fix, said, verdict): (&str, &str, &str),
        last: &'static str,
        meanwhile: &dyn Fn(&Checkout),
    ) -> (String, String) {
        let checkout = says_one();
        let got = |name: &str| checkout.0.join(name);
        support::fifo(&got("release"));
        let mut writer = wrote_two();
        writer.extend([
            expect(r#""text":"Check by checker · Small: fix or answer its "#),
            shell(&format!("printf '{fix}\\n' >a.txt")),
            chunk(said),
            done(4, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let (held, drawn, hints, _) = chat_checking(
            &checkout,
            writer,
            vec![line(ASKED)],
            Checking {
                looks: vec![
                    look(&got("first"), FOUND),
                    look_once_released(&got("second"), &got("release"), verdict),
                ],
                drawn: vec![then(last, || vec![Event::InputClosed])],
                beside: vec![
                    typing(CHANGED, "/check"),
                    then("(review #2 · checker · Small · working)\n", || {
                        meanwhile(&checkout);
                        std::fs::write(got("release"), b"go\n").unwrap();
                        Vec::new()
                    }),
                ],
                answer: &mut |_| "yes",
                before_end: Vec::new(),
            },
        );
        held.unwrap();
        (drawn, hints)
    }

    // A file the turns changed is changed again while the first look goes.
    let nothing = "Check by checker · Small: it found nothing to report in what the turns \
                   changed (1 file); files here have changed since it began";
    let (drawn, next) = first_look(&|checkout| checkout.write("a.txt", "three\n"));
    assert_eq!(
        drawn,
        format!(
            "Fake 1.0\n\
             It says two now.\n\
             [checker · Small · review #1 · finished]\n\
             \x20 | CHECK: none\n\
             ({OUTSIDE}: changed a.txt)\n\
             ({nothing})\n\
             (Fake was sent N characters to catch it up)\n\
             heard\n"
        )
    );
    // The working agent is told both, the change first.
    let told = next.first().unwrap();
    let (changed, checked) = (told.find(OUTSIDE).unwrap(), told.find(nothing).unwrap());
    assert!(changed < checked, "{told}");

    // No snapshot can be taken when the first look ends: it is said once.
    let (drawn, _) = first_look(&|checkout| {
        let made = std::fs::File::create(checkout.work().join("large.bin")).unwrap();
        made.set_len((1 << 28) + 1).unwrap();
    });
    let unseen = format!(
        "\x20 | CHECK: none\n\
         (Check by checker · Small: it found nothing to report in what the turns changed \
         (1 file); no snapshot of the files could be taken to see whether they have changed \
         since it began: {LARGE})\n\
         (Fake was sent N characters to catch it up)\n\
         heard\n"
    );
    assert!(drawn.ends_with(&unseen), "{drawn}");
    assert_eq!(drawn.matches(LARGE).count(), 1, "{drawn}");

    // A file appears while the second look goes, and it settles its finding.
    let (drawn, _) = second_look(
        (
            "three",
            "FIXED 1: a.txt says three now\n",
            "SETTLED 1: it says three\nCHECK: settled\n",
        ),
        "it takes each as settled",
        &|checkout| checkout.write("b.txt", "new\n"),
    );
    let settled = format!(
        "\x20 | CHECK: settled\n\
         ({OUTSIDE}: added b.txt)\n\
         (Check by checker · Small: Fake fixed or answered its 1 finding, and it takes each \
         as settled; files here have changed since its second look began)\n"
    );
    assert!(drawn.ends_with(&settled), "{drawn}");

    // The file in dispute is changed while the second look goes: its lines
    // are shown as the checker saw them, and are not said to be as it is now.
    let (drawn, hints) = second_look(
        (
            "2",
            "FIXED 1: it says 2 now\n",
            "DISPUTED 1: 2 is not three\nCHECK: disputed\n",
        ),
        "still disputed after Fake's answer",
        &|checkout| checkout.write("a.txt", "three\n"),
    );
    let disputed = format!(
        "\x20 | CHECK: disputed\n\
         ({OUTSIDE}: changed a.txt)\n\
         (Check by checker · Small: 1 of its 1 finding still disputed after Fake's answer; \
         files here have changed since its second look began)\n"
    );
    assert!(drawn.ends_with(&disputed), "{drawn}");
    let set_out = "Finding 1, as checker · Small put it:\n\
                   \x20 | a.txt:1: says two, and the developer asked for three (sure)\n\
                   a.txt, around line 1, as checker · Small last saw it:\n\
                   \x20 |    1  2\n\
                   Fake said it fixed that:\n\
                   \x20 | it says 2 now\n\
                   checker · Small then said:\n\
                   \x20 | 2 is not three\n\
                   (yours to settle: your next message goes to Fake, with what checker · Small \
                   last said)\n";
    assert!(hints.ends_with(set_out), "{hints}");
}

// A reopened chat starts no check again. One that ran to its end is told as
// it went; one cut off in the working agent's turn is told as far as it
// got, and nothing is said of how it would have ended.
#[test]
fn a_reopened_chat_tells_a_check_as_far_as_it_went_and_starts_none() {
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    let (held, _, _, _) = chat_checking(
        &checkout,
        fixes(
            "FIXED 1: a.txt says three now\n",
            vec![Step::UntilInputCloses],
        ),
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&got("first"), FOUND), settles(&got("second"))],
            drawn: vec![then(SETTLED, || vec![Event::InputClosed])],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    let mut writer = opening();
    writer.extend([
        keeping(&got("next")),
        chunk("heard"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line("/runs"), line("next")],
        Checking {
            looks: Vec::new(),
            drawn: vec![then("heard\n", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    let sent = "Fake was sent what checker · Small found in its check, to fix or answer";
    let first = "Review question: check of what the turns changed\n\
                 finished\n\
                 FINDING 1: a.txt:1: says two, and the developer asked for three (sure)\n\
                 CHECK: findings\n";
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             (reopened: 7 turns before this; the last 6 follow)\n\
             [Fake]\n\
             It says two now.\n\
             [checker · Small · review #1]\n\
             {first}\
             ({sent})\n\
             [Fake]\n\
             FIXED 1: a.txt says three now\n\
             [checker · Small · review #2]\n\
             Review question: check, second look\n\
             finished\n\
             SETTLED 1: it says three\n\
             CHECK: settled\n\
             {SETTLED}\
             (the agent has not seen these: they go with your next message, shown first)\n\
             (Fake was sent N characters to catch it up)\n\
             heard\n"
        )
    );
    assert!(
        hints.starts_with(
            "Writer · Fake · idle  \n\
             #1 · checker · Small · finished  check of what the turns changed\n\
             #2 · checker · Small · finished  check, second look\n\
             Before your message, Fake would be sent this to catch it up:\n"
        ),
        "{hints}"
    );
    let caught_up = &kept(&got("next"))[0];
    assert!(
        caught_up.contains(&format!(
            "\nWhat happened since you last spoke, in order:\n\
             - The developer, to Fake: make a.txt say three\n\
             - Fake answered, beginning: It says two now.\n\
             - checker · Small · review #1 answered, beginning: {first}\
             - {sent}\n\
             - Fake answered, beginning: FIXED 1: a.txt says three now\n\
             - checker · Small · review #2 answered, in full:\n\
             Review question: check, second look\n\
             finished\n\
             SETTLED 1: it says three\n\
             CHECK: settled\n\
             - {}\n\n",
            told_of(SETTLED)
        )),
        "{caught_up}"
    );

    // Cut off in the working agent's turn on what was found.
    let checkout = says_one();
    let got = |name: &str| checkout.0.join(name);
    let mut writer = wrote_two();
    writer.extend([
        expect(r#""text":"Check by checker · Small: fix or answer its "#),
        shell("printf 'three\\n' >a.txt"),
        chunk("Looking.\n"),
        Step::UntilInputCloses,
    ]);
    let (held, _, _, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: vec![look(&got("first"), FOUND)],
            drawn: vec![then("Looking.\n", || {
                vec![Event::Interrupt, Event::Interrupt, read_on()]
            })],
            beside: vec![typing(CHANGED, "/check")],
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    let mut writer = opening();
    writer.extend([
        keeping(&got("next")),
        chunk("heard"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line("/runs"), line("/changes"), line("next")],
        Checking {
            looks: Vec::new(),
            drawn: vec![then("heard\n", || vec![Event::InputClosed])],
            beside: Vec::new(),
            answer: &mut |_| "yes",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    let cut_off = "Fake's turn (\"Check by checker · Small: fix or answer its 1 finding\") never \
                   finished; since it began, by it or outside it";
    assert_eq!(
        counted(&drawn),
        format!(
            "Fake 1.0\n\
             (reopened: 4 turns before this; the last 4 follow)\n\
             > make a.txt say three (to Fake)\n\
             [Fake]\n\
             It says two now.\n\
             [checker · Small · review #1]\n\
             {first}\
             ({sent})\n\
             (the agent has not seen these: they go with your next message, shown first)\n\
             ({cut_off}: changed a.txt)\n\
             (Fake was sent N characters to catch it up)\n\
             heard\n"
        )
    );
    assert!(
        hints.starts_with(&format!(
            "Writer · Fake · idle  \n\
             #1 · checker · Small · finished  check of what the turns changed\n\
             {cut_off}, 1 file changed:\n\
             \x20 changed  a.txt  +1 -1\n\
             /changes <file> shows how one changed; /undo puts the turn's files back.\n\
             Before your message, Fake would be sent this to catch it up:\n"
        )),
        "{hints}"
    );
    // Nothing says how the check would have ended.
    assert!(!format!("{drawn}{hints}").contains("Check by checker · Small not"));
    let caught_up = &kept(&got("next"))[0];
    assert!(
        caught_up.contains(&format!(
            "- checker · Small · review #1 answered, in full:\n\
             {first}\
             - {sent}\n\
             - {cut_off}: changed a.txt\n\n"
        )),
        "{caught_up}"
    );
}

// A change too long to tell whole is told as far as its limit goes, in
// whole lines, and the checker is told that the rest is in the files.
#[test]
fn a_change_too_long_to_tell_whole_is_cut_at_a_line_and_said_to_be() {
    let checkout = says_one();
    let mut writer = opening();
    writer.extend([
        prompt(ASKED),
        shell(
            "i=0; while [ $i -lt 500 ]; do printf 'line %s of a long file, the same again\\n' \
             $i; i=$((i+1)); done >long.txt",
        ),
        chunk("Written."),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (held, _, hints, _) = chat_checking(
        &checkout,
        writer,
        vec![line(ASKED)],
        Checking {
            looks: Vec::new(),
            drawn: Vec::new(),
            beside: vec![
                typing(CHANGED, "/check"),
                then("(check declined)\n", || vec![Event::InputClosed]),
            ],
            answer: &mut |_| "no",
            before_end: Vec::new(),
        },
    );
    held.unwrap();
    let (_, change) = hints.split_once("  |   added    long.txt  +500\n").unwrap();
    let (patch, rest) = change
        .split_once("  | (how the rest changed is not told here: read the files)\n")
        .unwrap();
    assert!(
        rest.starts_with("  | \n  | Check that change against"),
        "{rest}"
    );
    // Each line is shown after four characters: at most one line is short of the limit.
    let told: usize = patch.lines().map(|line| line.len() - 4 + 1).sum();
    assert!((11_958..=12_000).contains(&told), "{told}");
    let last = patch.lines().last().unwrap();
    assert!(last.ends_with(" of a long file, the same again"), "{last}");
}

// ---- A check held outside any chat: `telmoni check`.
