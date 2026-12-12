//! Checks and runs through the binary.

use super::*;

// `check` has the one agent added, or the one named, check the uncommitted
// changes, and its exit status says how that went: with no agent, outside a
// Git working tree or with a name that is nobody's it fails; with nothing
// to check it succeeds; and with nobody at a terminal to say yes it starts
// no agent and says the change was not checked.
#[cfg(unix)]
#[test]
fn check_ends_with_how_it_went_and_starts_no_agent_unasked() {
    let sandbox = Sandbox::new();
    let failed = |args: &[&str], path: &str, why: &str| {
        let out = sandbox.run(args, &[("PATH", path)]);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert_eq!(stdout(&out), "", "{args:?}");
        assert!(stderr(&out).contains(why), "{args:?}: {}", stderr(&out));
    };
    failed(&["check"], "", "no agent to check with");

    // An agent that leaves a mark if it is ever started.
    let started = sandbox.root.join("started");
    let mark = support::shell(&format!("echo started >'{}'", started.display()));
    let path = added_agent(&sandbox, &[mark]);
    failed(
        &["check"],
        &path,
        "the files here could not be read for a check: this folder is not in a Git working tree",
    );

    says_two_uncommitted(&sandbox);
    git(&sandbox, &["commit", "--quiet", "-am", "second"]);
    let unchanged = sandbox.run(&["check"], &[("PATH", &path)]);
    assert_eq!(unchanged.status.code(), Some(0), "{}", stderr(&unchanged));
    assert_eq!(
        stdout(&unchanged),
        "Nothing to check: the files here are as the last commit has them\n"
    );
    assert_eq!(stderr(&unchanged), "");

    std::fs::write(sandbox.work().join("a.txt"), "three\n").unwrap();
    let unasked = "(not checked: a check starts on a yes at a terminal, where what the agent \
                   would be sent is shown first)\n";
    let piped = typed(&sandbox, &["check"], &path, b"yes\n");
    assert_eq!(piped.status.code(), Some(5));
    assert_eq!(
        (stdout(&piped).as_str(), stderr(&piped).as_str()),
        ("", unasked)
    );

    failed(
        &["check", "--with", "goose"],
        &path,
        "`goose` names no one agent you added: telmoni agent list shows them",
    );
    let agent = sandbox.root.join("bin").join("opencode");
    let second = sandbox.run(
        &["agent", "add", "mine", "--command", agent.to_str().unwrap()],
        &[("PATH", &path)],
    );
    assert!(second.status.success(), "{}", stderr(&second));
    failed(
        &["check"],
        &path,
        "name the agent that checks, as telmoni check --with <ID>: opencode, mine",
    );
    for named in ["mine", "opencode"] {
        let out = sandbox.run(&["check", "--with", named], &[("PATH", &path)]);
        assert_eq!(out.status.code(), Some(5), "{named}");
        assert_eq!(stderr(&out), unasked, "{named}");
    }

    // A command line that is not understood ends as it does for any command.
    let mistyped = sandbox.run(&["check", "--wiht", "mine"], &[("PATH", &path)]);
    assert_eq!(mistyped.status.code(), Some(2));
    assert!(!started.exists());

    let help = sandbox.run(&["check", "--help"], &[]);
    assert!(
        stdout(&help).contains(
            "Exit status: 0 nothing found, 3 findings, 5 the change was not checked, 1 any \
             other failure.\n"
        ),
        "{}",
        stdout(&help)
    );
}

// At a terminal `check` shows what the agent would be sent and starts it on
// a yes, in the copy a review reads: the agent finds its files there, none
// that may hold a secret, and what it writes there stays there; what it
// found is printed with the lines it names, and the command ends with 3.
#[cfg(target_os = "linux")]
#[test]
fn check_at_a_terminal_starts_the_agent_in_a_copy_on_a_yes() {
    use support::{Step, chunk, done, opening, shell};
    let sandbox = Sandbox::new();
    says_two_uncommitted(&sandbox);
    let mut steps = vec![
        shell(r#"case "$PWD" in /tmp/telmoni-review-*/tree) ;; *) exit 21 ;; esac"#),
        shell(r#"[ "$(/usr/bin/cat a.txt)" = two ] || exit 22"#),
        shell("[ ! -e .env ] || exit 23"),
        shell("(: >new) || exit 24"),
    ];
    steps.extend(opening());
    steps.extend([
        shell("IFS= read -r line || exit 7"),
        chunk("FINDING 1: a.txt:1: says two (sure)\nCHECK: findings\n"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::running(&sandbox, &["check"], &path);
    terminal.until(b"Check with opencode");
    terminal.until(b"  | +two");
    terminal.until(b"? Start this check?");
    // A yes typed before the question could be read is asked for again.
    loop {
        terminal.keys(b"yes\n");
        let starting: &[u8] = b"(check \xc2\xb7 opencode \xc2\xb7 starting)";
        if terminal.until_one_of(&[starting, b"answer it again)"]) == 0 {
            break;
        }
    }
    let (status, written) = terminal.ended_with();
    let written = String::from_utf8_lossy(&written).replace("\r\n", "\n");
    let (_, after) = written.rsplit_once("starting)\n").unwrap();
    assert!(!written.contains("synthetic-value"), "{written}");
    assert_eq!(
        after,
        "(check · opencode · model unreported · working)\n\
         [opencode · model unreported · check · finished]\n\
         \x20 | FINDING 1: a.txt:1: says two (sure)\n\
         \x20 | CHECK: findings\n\
         Finding 1: a.txt, around line 1, as the checker read it:\n\
         \x20 |    1  two\n\
         Check by opencode · model unreported: 1 finding in what differs from the last \
         commit (1 file)\n"
    );
    assert_eq!(status, Some(3));
    assert_eq!(
        std::fs::read_to_string(sandbox.work().join("a.txt")).unwrap(),
        "two\n"
    );
    assert!(!sandbox.work().join("new").exists());
}

// At a terminal a run starts on a yes in a clone of its own: its agent
// finds the folder's files there, uncommitted changes included and none
// that may hold a secret. What it made comes into the developer's folder
// only once they keep it, on a yes.
#[cfg(target_os = "linux")]
#[test]
fn a_run_at_a_terminal_works_in_a_clone_and_is_kept_on_a_yes() {
    use support::{Step, chunk, done, opening, shell};
    let sandbox = Sandbox::new();
    says_two_uncommitted(&sandbox);
    // One stand-in is both the writer and the run's agent, in its clone.
    let mut steps = vec![shell(r#"if [ "${PWD#*.runs/}" != "$PWD" ]; then"#)];
    steps.extend([
        shell(r#"[ "$(/usr/bin/cat a.txt)" = two ] || exit 22"#),
        shell("[ ! -e .env ] || exit 23"),
    ]);
    steps.extend(opening());
    steps.extend([
        shell("IFS= read -r line || exit 7"),
        shell("printf 'made\\n' >made.txt || exit 25"),
        chunk("made it"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
        shell("else"),
    ]);
    steps.extend(opening());
    steps.extend([Step::UntilInputCloses, shell("fi")]);
    let path = added_agent(&sandbox, &steps);
    let mut terminal = OnATerminal::chat(&sandbox, &path);
    terminal.until(b"> ");
    terminal.keys(b"/run opencode = make it\r");
    terminal.until(b"Start this run?");
    terminal.confirm(b"starting, from the files as they are now)");
    // Its turn is drawn whole once it ends, with what it changed.
    terminal.until("[Fake · run #1 · finished]".as_bytes());
    terminal.until(b"  | made it");
    terminal.until(b"(run #1 changed 1 file in its copy: added made.txt)");
    assert!(!sandbox.work().join("made.txt").exists());
    terminal.keys(b"/keep 1\r");
    terminal.until(b"? Keep this file?");
    terminal.confirm(b"(/undo takes that back");
    terminal.keys(b"/quit\r");
    let written = String::from_utf8_lossy(&terminal.ended()).into_owned();
    assert!(!written.contains("synthetic-value"), "{written}");
    let made = std::fs::read_to_string(sandbox.work().join("made.txt")).ok();
    assert_eq!(made.as_deref(), Some("made\n"));
    let read = |file: &str| std::fs::read_to_string(sandbox.work().join(file)).unwrap();
    assert_eq!(read("a.txt"), "two\n");
    assert_eq!(read(".env"), "KEY=synthetic-value\n");
}
