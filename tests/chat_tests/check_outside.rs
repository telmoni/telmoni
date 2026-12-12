//! A check outside a chat.

use super::*;

/// Where what is printed goes when its reader has gone, or cannot take it.
struct Unwritable(std::io::ErrorKind);

impl Write for Unwritable {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(self.0.into())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

const OUTSIDE_ASK: &str = "\nNothing says what the change is for but the change itself. Report \
    what is wrong in it: a mistake, something left half done, something it breaks. Leave out \
    style, and what you would only have done differently.\n\n\
    Say first what you needed to run and could not, if anything: a test, say. Then end your \
    answer in this form, with nothing after it:\n\
    FINDING <number>: <file>:<line>: <what is wrong, and why> (<sure, likely or unsure>)\n\
    CHECK: <findings or none>\n\
    Give one FINDING line for each thing you report, numbered from 1. End with `CHECK: \
    findings`, or with `CHECK: none` when you report nothing.\n";

// Outside a chat, a check sends an agent what the working files hold
// against the last commit, as the person was shown it, and prints what the
// agent answered, the lines each finding names, and one line that says how
// it ended. The person's repository is left as it was.
#[test]
fn a_check_outside_a_chat_prints_what_the_checker_found() {
    let checkout = says_two_uncommitted();
    let sent = checkout.0.join("sent");
    let before = checkout.state();
    let new_file = if cfg!(target_os = "linux") {
        "/tmp/telmoni-review-7-0/tree/new.txt"
    } else {
        "new.txt"
    };
    let said = format!(
        "I could not run the tests.\n\
                FINDING 1: a.txt:1: says two (sure)\n\
                FINDING 2: `{new_file}:1`: nothing reads it (unsure)\n\
                FINDING 3: the change has no test (likely)\n\
                CHECK: findings\n"
    );
    let (ended, printed, hints, started) =
        check_outside(&checkout, Outside::answering(look(&sent, &said), "yes"));
    assert_eq!(ended.unwrap(), check::Outcome::Findings);
    assert_eq!(check::Outcome::Findings.status(), 3);
    assert_eq!(started, 1);
    let brief = format!(
        "{OUTSIDE_HEAD}\nThe change to check: what the working files hold now against the \
         last commit.\n\
         \x20 changed  a.txt  +1 -1\n\
         \x20 added    new.txt  +1\n\
         diff --git a/a.txt b/a.txt\n\
         index 5626abf..f719efd 100644\n\
         --- a/a.txt\n\
         +++ b/a.txt\n\
         @@ -1 +1 @@\n\
         -one\n\
         +two\n\
         diff --git a/new.txt b/new.txt\n\
         new file mode 100644\n\
         index 0000000..3e75765\n\
         --- /dev/null\n\
         +++ b/new.txt\n\
         @@ -0,0 +1 @@\n\
         +new\n\
         {OUTSIDE_ASK}"
    );
    assert_eq!(kept(&sent), std::slice::from_ref(&brief));
    assert_eq!(
        hints,
        format!(
            "{}(check · checker · starting)\n(check · checker · Small · working)\n",
            preview_outside(&brief)
        )
    );
    assert_eq!(
        printed,
        format!(
            "[checker · Small · check · finished]\n\
         \x20 | I could not run the tests.\n\
         \x20 | FINDING 1: a.txt:1: says two (sure)\n\
         \x20 | FINDING 2: `{new_file}:1`: nothing reads it (unsure)\n\
         \x20 | FINDING 3: the change has no test (likely)\n\
         \x20 | CHECK: findings\n\
         Finding 1: a.txt, around line 1, as the checker read it:\n\
         \x20 |    1  two\n\
         Finding 2: {new_file}, around line 1, as the checker read it:\n\
         \x20 |    1  new\n\
         Check by checker · Small: 3 findings in what differs from the last commit (2 files)\n"
        )
    );
    assert!(!format!("{printed}{hints}").contains("synthetic-value"));
    assert_eq!(checkout.state(), before);
}

// A checker that reports nothing is said to have found nothing, and the
// command ends as it does when nothing differs.
#[test]
fn a_check_outside_a_chat_that_finds_nothing_says_so() {
    let checkout = says_two_uncommitted();
    let sent = checkout.0.join("sent");
    let (ended, printed, _, _) = check_outside(
        &checkout,
        Outside::answering(look(&sent, "All of it holds.\nCHECK: none\n"), "y"),
    );
    assert_eq!(ended.unwrap(), check::Outcome::Clean);
    assert_eq!(check::Outcome::Clean.status(), 0);
    assert_eq!(
        printed,
        "[checker · Small · check · finished]\n\
         \x20 | All of it holds.\n\
         \x20 | CHECK: none\n\
         Check by checker · Small: it found nothing to report in what differs from the last \
         commit (2 files)\n"
    );
}

// ⚠ A check that did not run to a verdict is never said to have found
// nothing: an answer in no form this command reads, a checker that goes
// before it ends, and a turn that ends another way.
#[test]
fn a_check_outside_a_chat_without_a_verdict_is_not_checked() {
    let mut gone = opening_offering(offering("small", &[("small", "Small")]));
    gone.extend([
        shell("IFS= read -r line || exit 7"),
        chunk("CHECK: none\n"),
        Step::Exit(3),
    ]);
    let mut refused = opening_offering(offering("small", &[("small", "Small")]));
    refused.extend([
        shell("IFS= read -r line || exit 7"),
        chunk("CHECK: none\n"),
        done(3, "refusal"),
        Step::UntilInputCloses,
    ]);
    let cases = [
        (
            look(&PathBuf::from("/dev/null"), "Looks good to me.\n"),
            "[checker · Small · check · finished]\n\
             \x20 | Looks good to me.\n\
             Check by checker · Small: the change was not checked: its answer gave no verdict \
             this command can read\n",
        ),
        (
            gone,
            "[checker · Small · check · failed (reviewer disconnected)]\n\
             \x20 | CHECK: none\n\
             Check by checker · Small: the change was not checked: its review ended as: failed \
             (reviewer disconnected)\n",
        ),
        (
            refused,
            "[checker · Small · check · refusal]\n\
             \x20 | CHECK: none\n\
             Check by checker · Small: the change was not checked: its review ended as: \
             refusal\n",
        ),
    ];
    for (checker, said) in cases {
        let checkout = says_two_uncommitted();
        let (ended, printed, _, _) = check_outside(&checkout, Outside::answering(checker, "yes"));
        assert_eq!(ended.unwrap(), check::Outcome::NotChecked, "{said}");
        assert_eq!(printed, said);
    }
    assert_eq!(check::Outcome::NotChecked.status(), 5);
}

// A checker that cannot start leaves the change said to be not checked,
// with why it did not start.
#[test]
fn a_check_outside_a_chat_whose_checker_cannot_start_is_not_checked() {
    let checkout = says_two_uncommitted();
    let with = Outside {
        checker: None,
        ..Outside::answering(Vec::new(), "yes")
    };
    let (ended, printed, hints, started) = check_outside(&checkout, with);
    assert_eq!(ended.unwrap(), check::Outcome::NotChecked);
    assert_eq!(started, 1);
    let (first, last) = printed.trim_end().split_once('\n').unwrap();
    assert!(first.starts_with("[checker · check · failed ("), "{first}");
    assert!(
        last.starts_with(
            "Check by checker: the change was not checked: its review ended as: failed ("
        ),
        "{last}"
    );
    assert!(!last.contains('\n'), "{last}");
    assert!(hints.ends_with("(check · checker · starting)\n"), "{hints}");
}

// Nothing is sent without a yes from a person who could read what would
// be: a no, an answer that is neither, input that ends, a key that stops,
// and no terminal at all each start no checker.
#[test]
fn a_check_outside_a_chat_starts_nothing_without_a_yes() {
    let declined = "(check declined: nothing was sent)\n";
    let cases: [(Vec<Event>, bool, &str); 5] = [
        (vec![line("no")], true, declined),
        (
            vec![line("maybe"), line("N")],
            true,
            "(answer yes or no)\n(check declined: nothing was sent)\n",
        ),
        (vec![Event::InputClosed], true, declined),
        (vec![Event::Interrupt], true, declined),
        (
            vec![line("yes")],
            false,
            "(not checked: a check starts on a yes at a terminal, where what the agent would \
             be sent is shown first)\n",
        ),
    ];
    for (typed, at_terminal, said) in cases {
        let checkout = says_two_uncommitted();
        let with = Outside {
            checker: None,
            typed,
            beside: Vec::new(),
            before_end: Vec::new(),
            at_terminal,
            settle: Duration::ZERO,
        };
        let (ended, printed, hints, started) = check_outside(&checkout, with);
        assert_eq!(ended.unwrap(), check::Outcome::NotChecked, "{said}");
        assert_eq!(started, 0, "{said}");
        assert_eq!(printed, "", "{said}");
        assert!(hints.ends_with(said), "{hints}");
        // What would be sent is shown to a person, and to nobody else.
        assert_eq!(hints.contains("Check with checker"), at_terminal);
    }
}

// A line typed before the question could be read does not answer it.
#[test]
fn a_check_outside_a_chat_is_not_started_by_a_line_typed_ahead() {
    let checkout = says_two_uncommitted();
    let too_soon = "(typed before the question could be read: answer it again)\n";
    let with = Outside {
        checker: None,
        typed: vec![line("yes")],
        beside: vec![then(too_soon, || vec![Event::InputClosed])],
        before_end: Vec::new(),
        at_terminal: true,
        settle: Duration::from_secs(3600),
    };
    let (ended, _, hints, started) = check_outside(&checkout, with);
    assert_eq!(ended.unwrap(), check::Outcome::NotChecked);
    assert_eq!(started, 0);
    assert!(
        hints.ends_with(&format!("{too_soon}(check declined: nothing was sent)\n")),
        "{hints}"
    );
}

// The checker reads the files as they are when it starts: a file changed
// after the person was shown what would be sent starts no checker.
#[test]
fn a_check_outside_a_chat_does_not_start_on_files_that_changed_since_shown() {
    let checkout = says_two_uncommitted();
    let with = Outside {
        checker: None,
        typed: Vec::new(),
        beside: vec![then("? Start this check?", || {
            checkout.write("a.txt", "three\n");
            vec![line("yes")]
        })],
        before_end: Vec::new(),
        at_terminal: true,
        settle: Duration::ZERO,
    };
    let (ended, printed, hints, started) = check_outside(&checkout, with);
    assert_eq!(ended.unwrap(), check::Outcome::NotChecked);
    assert_eq!((started, printed.as_str()), (0, ""));
    assert!(
        hints.ends_with(
            "(the check did not start: the files changed after you were shown what would be \
             sent; telmoni check shows them as they are now)\n"
        ),
        "{hints}"
    );
}

// With nothing to check the person is asked nothing, at a terminal or not;
// and a folder in no Git working tree is an error that says so.
#[test]
fn a_check_outside_a_chat_with_nothing_to_check_asks_nothing() {
    let unchanged = says_one();
    unchanged.git(&["add", "."]);
    unchanged.git(&["commit", "--quiet", "-m", "first"]);
    // What no snapshot covers is no change either.
    unchanged.write(".env", "KEY=synthetic-value\n");
    for at_terminal in [true, false] {
        let with = Outside {
            checker: None,
            // Read by nothing: a check that asked would take it for a no.
            typed: vec![Event::InputClosed],
            beside: Vec::new(),
            before_end: Vec::new(),
            at_terminal,
            settle: Duration::ZERO,
        };
        let (ended, printed, hints, started) = check_outside(&unchanged, with);
        assert_eq!(ended.unwrap(), check::Outcome::Clean);
        assert_eq!(
            printed,
            "Nothing to check: the files here are as the last commit has them\n"
        );
        assert_eq!((started, hints.as_str()), (0, ""));
    }

    let plain = Checkout::plain();
    plain.write("a.txt", "one\n");
    let with = Outside::answering(Vec::new(), "yes");
    let (ended, printed, hints, started) = check_outside(&plain, with);
    assert_eq!(
        ended.unwrap_err().to_string(),
        "the files here could not be read for a check: this folder is not in a Git working tree"
    );
    assert_eq!((started, printed.as_str(), hints.as_str()), (0, "", ""));
}

// A key that stops ends the checker's look, and a look that was stopped is
// not gone on with, though it had just answered: once while the checker is
// at work, twice without waiting for its end, and once as it ends.
#[test]
fn a_check_outside_a_chat_that_is_stopped_is_not_checked() {
    let working = "(check · checker · Small · working)\n";
    let at_work = || {
        let mut steps = opening_offering(offering("small", &[("small", "Small")]));
        steps.extend([shell("IFS= read -r line || exit 7"), Step::UntilInputCloses]);
        steps
    };
    let stopped = "[checker · Small · check · stopped]\n\
                   Check by checker · Small: the change was not checked: its review was \
                   stopped\n";
    for presses in [1, 2] {
        let checkout = says_two_uncommitted();
        let with = Outside {
            beside: vec![then(working, move || {
                (0..presses).map(|_| Event::Interrupt).collect()
            })],
            ..Outside::answering(at_work(), "yes")
        };
        let (ended, printed, hints, _) = check_outside(&checkout, with);
        assert_eq!(ended.unwrap(), check::Outcome::NotChecked);
        assert_eq!(printed, stopped);
        assert!(hints.ends_with("(stopping the check)\n"), "{hints}");
    }

    let checkout = says_two_uncommitted();
    let with = Outside {
        before_end: vec![Event::Interrupt],
        ..Outside::answering(look(&checkout.0.join("sent"), "CHECK: none\n"), "yes")
    };
    let (ended, printed, _, _) = check_outside(&checkout, with);
    assert_eq!(ended.unwrap(), check::Outcome::NotChecked);
    assert!(
        printed.ends_with(
            "Check by checker · Small: the change was not checked: its review was stopped\n"
        ),
        "{printed}"
    );
    assert!(!printed.contains("found nothing"), "{printed}");
}

// A finding's lines are read from the files as the checker was sent them,
// inside the folder: a place outside it, a file no snapshot covers and a
// line no file has show none, and the places of the first twenty are shown.
#[test]
fn a_check_outside_a_chat_shows_only_lines_of_the_files_it_covers() {
    let checkout = says_two_uncommitted();
    let mut said = String::from(
        "FINDING 1: .env:1: holds a key (sure)\n\
         FINDING 2: ../home/.gitconfig:1: outside (sure)\n\
         FINDING 3: /etc/hostname:1: outside (sure)\n\
         FINDING 4: a.txt:9: no such line (sure)\n\
         FINDING 5: kept.txt:1: unchanged, and read all the same (sure)\n",
    );
    for number in 6..=22 {
        said.push_str(&format!("FINDING {number}: a.txt:1: again (sure)\n"));
    }
    said.push_str("CHECK: findings\n");
    std::fs::write(checkout.0.join("home").join(".gitconfig"), "[user]\n").unwrap();
    let sent = checkout.0.join("sent");
    let (ended, printed, _, _) =
        check_outside(&checkout, Outside::answering(look(&sent, &said), "yes"));
    assert_eq!(ended.unwrap(), check::Outcome::Findings);
    let (_, places) = printed.split_once("  | CHECK: findings\n").unwrap();
    let mut shown = String::from(
        "Finding 5: kept.txt, around line 1, as the checker read it:\n  |    1  kept\n",
    );
    for number in 6..=20 {
        shown.push_str(&format!(
            "Finding {number}: a.txt, around line 1, as the checker read it:\n  |    1  two\n"
        ));
    }
    shown.push_str(
        "(the places of its first 20 findings are shown, and no more)\n\
         Check by checker · Small: 22 findings in what differs from the last commit (2 files)\n",
    );
    assert_eq!(places, shown);
    assert!(!printed.contains("synthetic-value"), "{printed}");
}

// A reader that has gone, as `head` does, is no failure: how the check
// ended is still what the command ends with. Output that cannot be
// written for another reason is an error, since a script would read it.
#[test]
fn a_check_outside_a_chat_ends_as_it_went_though_its_reader_has_gone() {
    let said = "FINDING 1: a.txt:1: says two (sure)\nCHECK: findings\n";
    let checkout = says_two_uncommitted();
    let with = Outside::answering(look(&checkout.0.join("sent"), said), "yes");
    let mut gone = Unwritable(std::io::ErrorKind::BrokenPipe);
    let (ended, _, started) = check_outside_to(&checkout, with, &mut gone);
    assert_eq!(ended.unwrap(), check::Outcome::Findings);
    assert_eq!(started, 1);

    let checkout = says_two_uncommitted();
    let with = Outside::answering(look(&checkout.0.join("sent"), said), "yes");
    let mut full = Unwritable(std::io::ErrorKind::StorageFull);
    let (ended, _, _) = check_outside_to(&checkout, with, &mut full);
    let why = ended.unwrap_err();
    assert!(
        why.to_string().starts_with("writing the output failed: "),
        "{why}"
    );
    let why = why.downcast_ref::<std::io::Error>().unwrap();
    assert_eq!(why.kind(), std::io::ErrorKind::StorageFull);
}

// What the checker found is of the files as they were when it began: a
// file changed while it looked is said beside the verdict.
#[test]
fn a_check_outside_a_chat_says_when_the_files_changed_while_the_checker_looked() {
    let checkout = says_two_uncommitted();
    let mut checker = opening_offering(offering("small", &[("small", "Small")]));
    checker.extend([
        shell("IFS= read -r line || exit 7"),
        shell("printf 'three\\n' >a.txt"),
        chunk("CHECK: none\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let (ended, printed, _, _) = check_outside(&checkout, Outside::answering(checker, "yes"));
    assert_eq!(ended.unwrap(), check::Outcome::Clean);
    assert!(
        printed.ends_with(
            "Check by checker · Small: it found nothing to report in what differs from the \
             last commit (2 files); files here have changed since it began\n"
        ),
        "{printed}"
    );
}
