//! What goes on beside an agent's turns keeps others waiting, for as long as it
//! does or until the person says what is to become of it.

use std::path::Path;

use super::folder::free;
use super::notes::{ends, turns};
use super::stopping::{last_of_each_call, telling_with, times};
use super::*;

/// What ends each word that a message waits for work of another agent's.
const WAITS: &str = "Ctrl-C stops waiting)\n";

/// A stand-in's call `t1`, which is over, of `command`.
fn ran(command: &str) -> [Step; 2] {
    let begins = json!({ "toolCallId": "t1", "title": "Run it", "kind": "execute",
        "status": "in_progress", "rawInput": { "command": command } });
    [
        update("tool_call", begins),
        update(
            "tool_call_update",
            json!({ "toolCallId": "t1", "status": "completed" }),
        ),
    ]
}

/// A chat between Fake, which leaves `/bin/cat` of a FIFO running beside its
/// one turn, and Other, which answers each message.
struct Left {
    checkout: Checkout,
    /// What the command waits for: it ends once this is written.
    ends_it: PathBuf,
    command: String,
}

impl Left {
    fn new() -> Self {
        let checkout = Checkout::new();
        let ends_it = checkout.0.join("ends-it");
        support::fifo(&ends_it);
        let command = format!("/bin/cat '{}' >/dev/null &", ends_it.display());
        Self {
            checkout,
            ends_it,
            command,
        }
    }

    /// The same with `command`, which runs a script: `watch.sh`, which does
    /// what `after` has once it need wait no longer.
    fn script(command: &str, after: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let left = Self {
            command: command.to_owned(),
            ..Self::new()
        };
        let script = left.checkout.work().join("watch.sh");
        let waits = format!(
            "#!/bin/sh\nread -r line <'{}'\n{after}",
            left.ends_it.display()
        );
        std::fs::write(&script, waits).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        left
    }

    /// The steps by which an agent leaves the command running.
    fn leaves(&self) -> Vec<Step> {
        // ⚠ It must not hold the agent's own pipes open.
        let command = self.command.replace(" &", " >/dev/null 2>&1 </dev/null &");
        let mut steps = vec![shell(&command.replace("nohup", "/usr/bin/nohup"))];
        steps.extend(ran(&self.command));
        steps.push(chunk("It runs."));
        steps
    }

    /// Whether the command still runs. ⚠ Nothing reads the FIFO once it has
    /// ended, and opening it to write would wait for a reader.
    fn runs(&self) -> bool {
        let named = self.ends_it.display().to_string();
        let all = std::fs::read_dir("/proc").unwrap().flatten();
        let mut lines = all.filter_map(|one| std::fs::read(one.path().join("cmdline")).ok());
        lines.any(|line| {
            let line = String::from_utf8_lossy(&line).into_owned();
            line.starts_with("/bin/cat\0") && line.contains(&named)
        })
    }

    /// Holds the chat, Fake doing what follows its first turn as `after` has
    /// it. What it drew, what it showed beside that, and what each was sent.
    fn chat(
        &self,
        after: Vec<Step>,
        thens: Vec<Then<'_>>,
    ) -> (String, String, [Vec<Vec<String>>; 2]) {
        let to = ["to-fake", "to-other"].map(|name| self.checkout.0.join(name));
        let mut fake = turns(&to[0], opening(), vec![self.leaves()]);
        fake.pop();
        fake.extend(after);
        fake.push(Step::UntilInputCloses);
        let other = turns(
            &to[1],
            opening_as("Other", serde_json::Value::Null),
            vec![vec![chunk("ONE")], vec![chunk("TWO")]],
        );
        let seconds = vec![("other-acp", "Other", other)];
        let (held, drawn, hints, _) = chat_in_among(&self.checkout, fake, seconds, thens);
        held.unwrap();
        (drawn, hints, to.map(|to| support::prompts(&to)))
    }
}

// A command that an agent left running can still change files: that it does is
// said as the turn ends, whatever the agent says of it, and a message to
// another agent waits for it. Once it is over the message goes by itself.
#[cfg(target_os = "linux")]
#[test]
fn a_message_to_another_agent_waits_for_a_command_that_still_runs() {
    let left = Left::new();
    let (drawn, hints, [_, other]) = left.chat(
        vec![],
        vec![
            typing("> ", "run it"),
            typing("> ", "/other look at it"),
            then(WAITS, || {
                assert!(left.runs());
                std::fs::write(&left.ends_it, "\n").unwrap();
                vec![]
            }),
            then("yes or no? ", || {
                assert!(!left.runs());
                vec![line("yes")]
            }),
            ends(),
        ],
    );
    let goes = format!(
        "(Fake still has this going in the background: \"{}\"",
        left.command
    );
    assert!(drawn.contains(&format!("{goes})\n")), "{drawn}");
    let waits = format!(
        "{goes}. That can change files: your message waits until it is over. /stop ends it, \
         /keep lets it go on, {WAITS}"
    );
    assert!(hints.contains(&waits), "{hints}");
    assert!(hints.contains("(nothing goes on in the background now: going on)\n"));
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].last().unwrap(), "look at it");
}

// ⚠ A script runs as what another program reads: it is found by that too.
#[cfg(target_os = "linux")]
#[test]
fn a_message_waits_for_a_script_that_still_runs() {
    for command in ["./watch.sh &", "nohup ./watch.sh >/dev/null 2>&1 &"] {
        let left = Left::script(command, "");
        let (drawn, _, [_, other]) = left.chat(
            vec![],
            vec![
                typing("> ", "run it"),
                typing("> ", "/other look at it"),
                then(WAITS, || {
                    std::fs::write(&left.ends_it, "\n").unwrap();
                    vec![]
                }),
                typing("yes or no? ", "yes"),
                ends(),
            ],
        );
        let goes = format!("(Fake still has this going in the background: \"{command}\")\n");
        assert!(drawn.contains(&goes), "{drawn}");
        assert_eq!(other.len(), 1);
    }
}

// `/stop` ends the agent with all it started, and starts it again; `/keep` lets
// the work go on, and nobody waits for it from then on. A pipe says either by
// its next line.
#[cfg(target_os = "linux")]
#[test]
fn work_that_others_wait_for_can_be_ended_or_let_be() {
    for (says, piped) in [("/stop", false), ("/keep", false), ("/keep", true)] {
        let left = Left::new();
        let mut again = Vec::new();
        if says == "/stop" {
            again.extend(opening());
            again.push(Step::UntilInputCloses);
        }
        let runs = std::cell::Cell::new(None);
        let mut thens = vec![
            typing("> ", "run it"),
            if piped {
                then("> ", move || {
                    vec![
                        Event::Line("/other look at it".to_owned()),
                        Event::Line(says.to_owned()),
                    ]
                })
            } else {
                typing("> ", "/other look at it")
            },
        ];
        if !piped {
            thens.push(typing(WAITS, says));
        }
        thens.extend([
            then("yes or no? ", || {
                runs.set(Some(left.runs()));
                vec![line("yes")]
            }),
            typing("> ", "and again"),
            ends(),
        ]);
        let to = ["to-fake", "to-other"].map(|name| left.checkout.0.join(name));
        let fake = turns(&to[0], opening(), vec![left.leaves()]);
        let other = turns(
            &to[1],
            opening_as("Other", serde_json::Value::Null),
            vec![vec![chunk("ONE")], vec![chunk("TWO")]],
        );
        let seconds = vec![("other-acp", "Other", other), ("fake", "Fake", again)];
        let (held, drawn, hints, _) = chat_in_among(&left.checkout, fake, seconds, thens);
        held.unwrap();
        assert_eq!(runs.get(), Some(says == "/keep"), "{says}: {hints}");
        let sent = support::prompts(&to[1]);
        let sent: Vec<_> = sent.iter().map(|sent| sent.last().unwrap()).collect();
        assert_eq!(sent, ["look at it", "and again"], "{hints}");
        // It is waited for once.
        assert_eq!(hints.matches(WAITS).count(), 1, "{hints}");
        let said = if says == "/stop" {
            "(ending Fake with what it has going, and starting it again)\n\
             (Fake starts afresh: what it missed goes with your next message)\n"
                .to_owned()
        } else {
            format!(
                "(\"{}\" may go on: nothing but a review waits for it. What it changes is told \
                 as changed outside a turn, or in ways the agent then at work did not report)\n",
                left.command
            )
        };
        assert!(hints.contains(&said), "{hints}");
        assert!(drawn.ends_with("TWO\n"), "{drawn}");
    }
}

// ⚠ What was let be beside messages is asked about once more before a review,
// whose findings are of what the files hold: let be there too, it is not again.
#[cfg(target_os = "linux")]
#[test]
fn what_is_let_be_is_asked_about_again_before_a_review() {
    let left = Left::new();
    let to = ["to-fake", "to-other"].map(|name| left.checkout.0.join(name));
    let fake = turns(&to[0], opening(), vec![left.leaves()]);
    let other = turns(
        &to[1],
        opening_as("Other", with_modes("plan")),
        ["ONE", "TWO", "THREE"].map(|said| vec![chunk(said)]).into(),
    );
    let (held, _, hints, _) = chat_with_modes(
        &left.checkout,
        fake,
        vec![("other-acp", "Other", other)],
        vec![
            typing("> ", "run it"),
            typing("> ", "/other look at it"),
            typing(WAITS, "/keep"),
            typing("yes or no? ", "yes"),
            typing("> ", "/reviewer @other check it"),
            typing(WAITS, "/keep"),
            typing("yes or no? ", "yes"),
            typing("> ", "and the tests"),
            then("> ", || {
                assert!(left.runs());
                vec![Event::InputClosed]
            }),
        ],
        Some(&review::configured()),
    );
    held.unwrap_or_else(|why| panic!("{why:#}\n{hints}"));
    let sent = support::prompts(&to[1]);
    let sent: Vec<_> = sent.iter().map(|sent| sent.last().unwrap()).collect();
    assert_eq!(sent, ["look at it", "check it", "and the tests"], "{hints}");
    assert_eq!(hints.matches(WAITS).count(), 2, "{hints}");
    for said in [
        "may go on: nothing but a review waits for it. What it changes",
        "may go on: nothing waits for it. What it changes",
    ] {
        assert_eq!(hints.matches(said).count(), 1, "{said}\n{hints}");
    }
}

// ⚠ What is let be can change a file while another agent works: that is told as
// none of its doing, and `/keep` says so.
#[cfg(target_os = "linux")]
#[test]
fn what_work_that_is_let_be_changes_is_told_as_nothing_the_agent_at_work_did() {
    let left = Left::script("./watch.sh &", "echo late >late.txt\n");
    let to = left.checkout.0.join("to-other");
    let ends_it = format!(
        "echo >'{}'; until [ -s late.txt ]; do sleep 0.01; done",
        left.ends_it.display()
    );
    let other = turns(
        &to,
        opening_as("Other", serde_json::Value::Null),
        vec![vec![shell(&ends_it), chunk("ONE")]],
    );
    let fake = turns(
        &left.checkout.0.join("to-fake"),
        opening(),
        vec![left.leaves()],
    );
    let (held, _, hints, _) = chat_in_among(
        &left.checkout,
        fake,
        vec![("other-acp", "Other", other)],
        vec![
            typing("> ", "run it"),
            typing("> ", "/other look at it"),
            typing(WAITS, "/keep"),
            typing("yes or no? ", "yes"),
            ends(),
        ],
    );
    held.unwrap();
    let kept = "(\"./watch.sh &\" may go on: nothing but a review waits for it. What it changes \
                is told as changed outside a turn, or in ways the agent then at work did not \
                report)\n";
    assert!(hints.contains(kept), "{hints}");
    let told = "(1 file changed in this turn in ways Other did not report; ";
    assert!(hints.contains(told), "{hints}");
}

// Earlier work has to finish or be stopped before changing modes.
#[cfg(target_os = "linux")]
#[test]
fn a_review_waits_for_what_its_own_agent_has_going() {
    for says in ["", "/stop", "/keep", "^C"] {
        let left = Left::new();
        let to = left.checkout.0.join("to-review");
        let went = std::cell::Cell::new(false);
        let end = || {
            assert!(left.runs());
            std::fs::write(&left.ends_it, "\n").unwrap();
            vec![]
        };
        let mut thens = vec![typing("> ", "run it"), typing("> ", "/reviewer look at it")];
        match says {
            "" => thens.push(then(WAITS, end)),
            "/keep" => thens.extend([
                typing(WAITS, says),
                then("started before review mode)\n", end),
            ]),
            "^C" => thens.push(then(WAITS, || vec![Event::Interrupt])),
            _ => thens.push(typing(WAITS, says)),
        }
        if says != "^C" {
            thens.push(then("yes or no? ", || {
                went.set(true);
                assert!(!left.runs());
                vec![line("yes")]
            }));
        }
        thens.push(then("> ", || {
            assert_eq!(left.runs(), says == "^C");
            vec![Event::InputClosed]
        }));
        let opens = || opening_offering(with_modes("plan"));
        let fake = turns(
            &left.checkout.0.join("to-fake"),
            opens(),
            vec![left.leaves(), vec![chunk("FOUND ONE")]],
        );
        let review = turns(&to, opens(), vec![vec![chunk("FOUND ONE")]]);
        let seconds = vec![("fake", "Fake", review)];
        let (held, _, hints, record) = chat_with_modes(
            &left.checkout,
            fake,
            seconds,
            thens,
            Some(&review::configured()),
        );
        held.unwrap();
        let waits = format!(
            "(Fake still has this going in the background: \"{}\". Earlier work must finish before a review: \
             your message waits until it is over. /stop ends it now, {WAITS}",
            left.command
        );
        assert_eq!(hints.matches(&waits).count(), 1, "{says}: {hints}");
        assert!(
            !hints.contains("the agents of a chat that was cut short"),
            "{hints}"
        );
        assert_eq!(went.get(), says != "^C", "{says}: {hints}");
        assert_eq!(record.contains("\"reviews\""), says != "^C", "{record}");
        assert_eq!(hints.contains("(it cannot go on: "), says == "/keep");
        assert_eq!(
            hints.contains("(no longer waiting: it was not sent)\n"),
            says == "^C"
        );
    }
}

// Who would not wait takes the message back, and the chat stays with the agent
// whose work goes on: that one gets its next message at once.
#[cfg(target_os = "linux")]
#[test]
fn a_message_that_waits_for_work_can_be_taken_back() {
    let left = Left::new();
    let (drawn, hints, [fake, other]) = left.chat(
        vec![
            expect(r#""method":"session/prompt""#),
            chunk("Still here."),
            done(4, "end_turn"),
        ],
        vec![
            typing("> ", "run it"),
            typing("> ", "/other look at it"),
            then(WAITS, || vec![Event::Interrupt]),
            typing("> ", "how is it going"),
            ends(),
        ],
    );
    assert!(hints.contains("(no longer waiting: it was not sent)\n"));
    assert!(
        drawn.contains("(nothing was sent; still Fake)\n"),
        "{drawn}"
    );
    assert_eq!(fake, [["run it"], ["how is it going"]]);
    assert!(other.is_empty());
}

// What an agent says itself goes on is waited for in the same way, and is over
// when it says so.
#[test]
fn a_message_waits_for_what_an_agent_says_goes_on() {
    let checkout = Checkout::new();
    let ends_it = checkout.0.join("ends-it");
    support::fifo(&ends_it);
    let mut fake = opening_v2("Fake");
    fake.extend([
        prompt("build"),
        taken(3, "u1"),
        state("running", None),
        tells_call(
            true,
            false,
            "t1",
            json!({ "title": "Build", "kind": "execute", "status": "in_progress",
                "rawInput": { "command": "make all" } }),
        ),
        state_beside("idle", json!([{ "type": "tool_call", "toolCallId": "t1" }])),
        shell(&format!("read -r line <'{}'", ends_it.display())),
        tells_call(true, false, "t1", json!({ "status": "completed" })),
        state_beside("idle", json!([])),
        Step::UntilInputCloses,
    ]);
    let to = checkout.0.join("to-other");
    let other = turns(
        &to,
        opening_as("Other", serde_json::Value::Null),
        vec![vec![chunk("ONE")]],
    );
    let (held, drawn, hints, _) = chat_in_among(
        &checkout,
        fake,
        vec![("other-acp", "Other", other)],
        vec![
            typing("> ", "build"),
            typing("> ", "/other look at it"),
            then(WAITS, || {
                assert!(support::prompts(&to).is_empty());
                std::fs::write(&ends_it, "\n").unwrap();
                vec![]
            }),
            typing("yes or no? ", "yes"),
            ends(),
        ],
    );
    held.unwrap();
    let waits =
        "(Fake still has this going in the background: \"make all\". That can change files: ";
    assert_eq!(hints.matches(waits).count(), 1, "{hints}");
    assert!(drawn.contains("(Fake finished this in the background)\n"));
    assert_eq!(support::prompts(&to).len(), 1);
}

// Files are not put back under work that goes on, and where nothing does
// neither word has anything to do.
#[cfg(target_os = "linux")]
#[test]
fn files_are_put_back_once_nothing_goes_on() {
    let left = Left::new();
    let to = left.checkout.0.join("to-fake");
    let mut did = vec![
        shell("printf 'made\\n' >made.txt"),
        reports("made.txt", None, "made\n"),
    ];
    did.extend(left.leaves());
    let (held, _, hints, _) = chat_in(
        &left.checkout,
        turns(&to, opening(), vec![did]),
        vec![
            typing("> ", "/stop"),
            typing("> ", "/keep"),
            typing("> ", "make it"),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            then(WAITS, || {
                assert!(left.checkout.read("made.txt").is_some());
                std::fs::write(&left.ends_it, "\n").unwrap();
                vec![]
            }),
            then("> ", || {
                assert_eq!(left.checkout.read("made.txt"), None);
                vec![Event::InputClosed]
            }),
        ],
    );
    held.unwrap();
    let nothing = "(nothing goes on in the background here)\n";
    assert_eq!(hints.matches(nothing).count(), 2, "{hints}");
    assert!(
        hints.contains("That can change files: putting files back waits until it is over."),
        "{hints}"
    );
}

// Typed while a turn goes on, `/stop` stops that, as Ctrl-C does.
#[test]
fn stop_stops_the_turn_that_goes_on() {
    let mut steps = opening();
    steps.extend([
        prompt("go"),
        chunk("I will go on for ever.\n"),
        expect(r#""method":"session/cancel""#),
        done(3, "cancelled"),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, _) = chat_at_a_terminal(
        steps,
        vec![line("go")],
        vec![
            ("for ever.", vec![line("/stop")]),
            ("(stopped)", vec![Event::InputClosed]),
        ],
        Some(vec![]),
    );
    held.unwrap();
    assert!(
        drawn.ends_with("(stopping this turn; interrupt again to end the chat)\n(stopped)\n"),
        "{drawn}"
    );
}

/// Whose command a v2 agent leaves running on a terminal, and when.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Leaves {
    /// One of an agent it started, which rests before it does itself.
    HelperFirst,
    /// One of an agent it started, which rests once the turn is over.
    HelperLast,
    /// One of an agent it started only once its turn was over.
    HelperLate,
    /// One of its own, which it ran only once its turn was over.
    ItselfLate,
}

impl Leaves {
    /// Each of them, the agent that was started saying itself what it has
    /// going, or nothing of that.
    fn each() -> [(Self, bool); 7] {
        [
            (Self::HelperFirst, true),
            (Self::HelperFirst, false),
            (Self::HelperLast, true),
            (Self::HelperLast, false),
            (Self::HelperLate, true),
            (Self::HelperLate, false),
            (Self::ItselfLate, true),
        ]
    }

    /// The session the command is run in.
    fn session(self) -> &'static str {
        match self {
            Self::ItselfLate => "s1",
            _ => "s2",
        }
    }
}

/// How the work that was left ends.
#[derive(Clone, Copy, PartialEq)]
enum Then4 {
    /// The command exits, and its agent says so.
    Exits,
    /// The agent is gone, with nothing said.
    Gone,
    /// The command exits with nothing more printed, and its agent says so:
    /// the file beside `said` named `over` is there once it has.
    Silent,
}

/// What `title`, a v2 agent, does in a chat in which `make serve` is left
/// running on a terminal as `leaves` has it: an agent it started `lists` the
/// terminal as what it has going, or says nothing of that. `said` is there
/// once all of it is told, and the rest comes once `ends_it` is there.
fn leaving(
    title: &str,
    (leaves, lists): (Leaves, bool),
    said: &Path,
    ends_it: &Path,
    then: Then4,
) -> Vec<Step> {
    let its = |said: Step| match leaves {
        Leaves::ItselfLate => said,
        _ => within("s2", said),
    };
    let helper =
        |state: serde_json::Value| started("s2", json!({ "title": "Helper", "state": state }));
    let terminal = || json!([{ "type": "terminal", "terminalId": "x" }]);
    let names_it = || state_beside("idle", json!([{ "type": "subagent", "sessionId": "s2" }]));
    let begins = [
        helper(json!({ "state": "running" })),
        its(state("running", None)),
    ];
    let serves = json!({ "title": "Serve", "kind": "execute", "status": "in_progress",
        "rawInput": { "command": "make serve" },
        "content": [{ "type": "terminal", "terminalId": "x" }] });
    let runs = [
        its(tells_call(true, true, "t1", serves)),
        its(prints_on("x", "listening\n")),
        its(tells_call(
            true,
            false,
            "t1",
            json!({ "status": "completed" }),
        )),
    ];
    let rests = [
        its(if lists {
            state_beside("idle", terminal())
        } else {
            state("idle", Some("end_turn"))
        }),
        helper(json!({ "state": "idle", "stopReason": "end_turn" })),
    ];
    let mut steps = opening_v2(title);
    steps.extend([prompt("build"), taken(3, "u1"), state("running", None)]);
    let nothing_yet = [says("a1", "Not yet."), state_beside("idle", json!([]))];
    match leaves {
        Leaves::HelperFirst => {
            steps.extend(begins);
            steps.extend(runs);
            steps.extend(rests);
            steps.extend([says("a1", "It serves."), names_it()]);
        }
        Leaves::HelperLast => {
            steps.extend(begins);
            steps.extend(runs);
            steps.extend([says("a1", "It serves."), names_it()]);
            steps.extend(rests);
        }
        Leaves::HelperLate => {
            steps.extend(nothing_yet);
            steps.extend(begins);
            steps.extend(runs);
            steps.push(names_it());
            steps.extend(rests);
        }
        Leaves::ItselfLate => {
            steps.extend(nothing_yet);
            steps.extend(runs);
            steps.push(state_beside("idle", terminal()));
        }
    }
    steps.extend([
        shell(&format!(": >'{}'", said.display())),
        shell(&format!(
            "until [ -e '{}' ]; do /bin/sleep 0.02; done",
            ends_it.display()
        )),
    ]);
    if then == Then4::Gone {
        steps.push(Step::Exit(3));
        return steps;
    }
    if then != Then4::Silent {
        steps.push(its(prints_on("x", "bye\n")));
    }
    steps.push(its(exits("x")));
    if leaves != Leaves::ItselfLate && lists {
        steps.push(its(state_beside("idle", json!([]))));
    }
    steps.push(state_beside("idle", json!([])));
    if then == Then4::Silent {
        let over = said.with_file_name("over");
        steps.push(shell(&format!(": >'{}'", over.display())));
    }
    steps.push(Step::UntilInputCloses);
    steps
}

/// Waits until the agent that keeps `said` has told all it was to, and the
/// chat has that. ⚠ The chat itself waits meanwhile: a line typed behind this
/// comes behind all of it.
pub(super) fn told_by_now(said: &Path) {
    let until = Instant::now() + Duration::from_secs(15);
    while !said.exists() {
        assert!(Instant::now() < until, "the agent never said it all");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(150));
}

/// How often `drawn` says that Fake has `name`, and nothing else, going on
/// beside its turns.
fn said_to_go_on(drawn: &str, name: &str) -> usize {
    let said = format!("(Fake still has this going in the background: \"{name}\")\n");
    drawn.matches(&said).count()
}

/// What ends the word that a message waits for `make serve`.
const SERVES: &str = "in the background: \"make serve\". That can change files: your message waits \
                      until it is over. /stop ends it, /keep lets it go on, Ctrl-C stops waiting)\n";

// ⚠ An agent that another started can come to rest while a command it ran
// still runs: by the protocol the one that started it goes on naming it, and
// it says itself what it has going, or nothing of that. Either way the command
// can still change files: it is said to go on, a message to another agent
// waits for it, and its end is drawn. The same where the two rest the other
// way round, and where all of it begins only once the turn is over.
#[test]
fn a_message_waits_for_the_command_that_a_started_agent_left_running() {
    for (leaves, lists) in Leaves::each() {
        let checkout = Checkout::new();
        let (said, ends_it) = (checkout.0.join("said"), checkout.0.join("ends-it"));
        let to = checkout.0.join("to-other");
        let other = turns(
            &to,
            opening_as("Other", serde_json::Value::Null),
            vec![vec![chunk("ONE")]],
        );
        let (held, drawn, hints, _) = chat_in_among(
            &checkout,
            leaving("Fake", (leaves, lists), &said, &ends_it, Then4::Exits),
            vec![("other-acp", "Other", other)],
            vec![
                typing("> ", "build"),
                then("> ", || {
                    told_by_now(&said);
                    vec![line("/other look at it")]
                }),
                then(SERVES, || {
                    assert!(support::prompts(&to).is_empty());
                    // No other chat works in the folder meanwhile. ⚠ What
                    // begins once a turn is over finds the folder let go: the
                    // chat has taken it again for that, before this message
                    // asks for it.
                    assert!(!free(&checkout), "{leaves:?}, lists {lists}");
                    std::fs::write(&ends_it, "").unwrap();
                    vec![]
                }),
                typing("yes or no? ", "yes"),
                ends(),
            ],
        );
        let all = format!("{leaves:?}, lists {lists}: {drawn}\n{hints}");
        held.unwrap_or_else(|error| panic!("{error:#}: {all}"));
        // It waited for that once, and was sent only once that was over.
        let waits = format!("(Fake still has this going {SERVES}");
        assert_eq!(hints.matches(&waits).count(), 1, "{all}");
        let over = hints.find("(nothing goes on in the background now: going on)\n");
        assert!(hints.find(&waits) < over, "{all}");
        assert!(over.is_some() && over < hints.find("yes or no? "), "{all}");
        assert_eq!(support::prompts(&to).len(), 1, "{all}");
        // The command was said to go on once: as the turn ended, where it was
        // left by then, and else as it came to be. The agent that ran it was
        // named where that worked on beside the turns.
        assert_eq!(said_to_go_on(&drawn, "make serve"), 1, "{all}");
        let beside = matches!(leaves, Leaves::HelperLast | Leaves::HelperLate);
        assert_eq!(
            said_to_go_on(&drawn, "Helper"),
            usize::from(beside),
            "{all}"
        );
        // And the end of the command is drawn, once.
        assert_eq!(drawn.matches("  bye\n").count(), 1, "{all}");
    }
}

// What was left running ends once, however it was left: its command is told to
// have printed its last, the agent that ran it to have rested, and each session
// that nothing goes on there any more. Nothing of it is given up meanwhile.
#[test]
fn what_a_v2_agent_left_running_is_told_to_end_once() {
    for (leaves, lists) in Leaves::each() {
        let dir = scratch();
        let (said, ends_it) = (dir.join("said"), dir.join("ends-it"));
        // It ends as soon as all of it is told.
        std::fs::write(&ends_it, "").unwrap();
        let steps = leaving("Fake", (leaves, lists), &said, &ends_it, Then4::Exits);
        let told = telling_with(
            steps,
            vec![line("build")],
            vec![],
            &mut |source, event, sender| {
                // The last it says: nothing goes on in its own session.
                let none = matches!(event, AgentEvent::Background(all) if all.is_empty());
                if none && &*source.session == "s1" {
                    let _ = sender.send(Event::InputClosed);
                }
            },
        );
        let all = || {
            format!(
                "{leaves:?}, lists {lists}: {}\n{:#?}",
                told.drawn, told.events
            )
        };
        told.held.as_ref().unwrap_or_else(|_| panic!("{}", all()));
        let session = leaves.session();
        let of_call = format!("fake {session} ");
        let its = |line: &&String| line.starts_with(&of_call) && line.contains(" t1 ");
        let ended = r#" printed "listening\nbye\n""#;
        let ends = told.events.iter().filter(its);
        assert_eq!(
            ends.filter(|line| line.ends_with(ended)).count(),
            1,
            "{}",
            all()
        );
        let last = last_of_each_call(&told);
        let last = &last[&(session.to_owned(), "t1".to_owned())];
        assert!(last.ends_with(ended), "{}", all());
        let given_up = |line: &String| line.contains(" cancelled") || line.contains(" failed");
        assert!(!told.events.iter().any(given_up), "{}", all());
        let helper = leaves != Leaves::ItselfLate;
        let rested = r#": agent s2 "Helper" completed"#;
        assert_eq!(times(&told, rested), usize::from(helper), "{}", all());
        // Each session that said something went on says once that nothing does.
        for (session, listed) in [("s1", true), ("s2", helper && lists)] {
            let of = format!("fake {session} ");
            let none = |line: &&String| line.starts_with(&of) && line.ends_with(": background []");
            let said = told.events.iter().filter(none).count();
            assert_eq!(said, usize::from(listed), "{session}: {}", all());
        }
        // It was said to go on once, and its end is drawn once: as what ended
        // in the background, where the turn it was run in is over.
        assert_eq!(said_to_go_on(&told.drawn, "make serve"), 1, "{}", all());
        assert_eq!(told.drawn.matches("  bye\n").count(), 1, "{}", all());
        let ended = "(Fake finished this in the background)\n$ make serve\n";
        let beside = matches!(leaves, Leaves::HelperFirst | Leaves::HelperLast);
        assert_eq!(
            told.drawn.matches(ended).count(),
            usize::from(beside),
            "{}",
            all()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}

// ⚠ An agent that is gone has nothing going on, whatever one it started had
// left running: a message that waited for that goes on, by itself. What the one
// that is gone said is shown before the other is told it all the same.
#[test]
fn a_message_that_waited_for_an_agent_that_is_gone_goes_on() {
    for lists in [true, false] {
        let checkout = Checkout::new();
        let (said, ends_it) = (checkout.0.join("said"), checkout.0.join("ends-it"));
        let to = checkout.0.join("to-fake");
        let fake = turns(&to, opening(), vec![vec![chunk("ONE")], vec![chunk("TWO")]]);
        let leaves = (Leaves::HelperFirst, lists);
        let second = leaving("Second", leaves, &said, &ends_it, Then4::Gone);
        let (held, drawn, hints, _) = chat_in_among(
            &checkout,
            fake,
            vec![("second", "Second", second)],
            vec![
                typing("> ", "hello"),
                typing("> ", "/second build"),
                typing("yes or no? ", "yes"),
                then("> ", || {
                    told_by_now(&said);
                    vec![line("/fake look at it")]
                }),
                // The agent ends at this, with all it started.
                then(SERVES, || {
                    std::fs::write(&ends_it, "").unwrap();
                    vec![]
                }),
                typing("yes or no? ", "yes"),
                ends(),
            ],
        );
        let all = format!("lists {lists}: {drawn}\n{hints}");
        held.unwrap_or_else(|error| panic!("{error:#}: {all}"));
        let waits = format!("(Second still has this going {SERVES}");
        assert_eq!(hints.matches(&waits).count(), 1, "{all}");
        let gone = "(Second stopped; naming it again starts it anew)\n";
        assert!(drawn.contains(gone), "{all}");
        let over = "(nothing goes on in the background now: going on)\n\
                    Before your message, Fake would be sent this to catch it up:\n";
        assert!(hints.contains(over), "{all}");
        let sent = support::prompts(&to);
        assert_eq!(sent.len(), 2, "{all}");
        assert_eq!(sent[1].last().unwrap(), "look at it", "{all}");
        assert!(drawn.ends_with("TWO\n"), "{all}");
    }
}

// What a started agent left running is ended or let be like any other work
// beside a turn: `/stop` ends the agent that started it with all of that, and
// `/keep` lets the command go on, so that nobody waits for it from then on.
#[test]
fn the_command_a_started_agent_left_running_can_be_ended_or_let_be() {
    for (says, lists) in [("/stop", true), ("/keep", true), ("/keep", false)] {
        let checkout = Checkout::new();
        let (said, ends_it) = (checkout.0.join("said"), checkout.0.join("ends-it"));
        let to = checkout.0.join("to-other");
        let other = turns(
            &to,
            opening_as("Other", serde_json::Value::Null),
            vec![vec![chunk("ONE")]],
        );
        let mut seconds = vec![("other-acp", "Other", other)];
        if says == "/stop" {
            let mut again = opening_v2("Fake");
            again.push(Step::UntilInputCloses);
            seconds.push(("fake", "Fake", again));
        }
        let leaves = (Leaves::HelperFirst, lists);
        let (held, drawn, hints, _) = chat_in_among(
            &checkout,
            leaving("Fake", leaves, &said, &ends_it, Then4::Exits),
            seconds,
            vec![
                typing("> ", "build"),
                then("> ", || {
                    told_by_now(&said);
                    vec![line("/other look at it")]
                }),
                typing(SERVES, says),
                typing("yes or no? ", "yes"),
                ends(),
            ],
        );
        let all = format!("{says}, lists {lists}: {drawn}\n{hints}");
        held.unwrap_or_else(|error| panic!("{error:#}: {all}"));
        // It was waited for once, and the message went by what was said.
        assert_eq!(hints.matches(WAITS).count(), 1, "{all}");
        let said = if says == "/stop" {
            "(ending Fake with what it has going, and starting it again)\n"
        } else {
            "(\"make serve\" may go on: nothing but a review waits for it. What it changes is \
             told as changed outside a turn, or in ways the agent then at work did not report)\n"
        };
        assert!(hints.contains(said), "{all}");
        assert_eq!(support::prompts(&to).len(), 1, "{all}");
        assert!(drawn.ends_with("ONE\n"), "{all}");
    }
}

/// What ends the word that a message waits for work an agent began by itself.
const ITSELF: &str = "in the background: work it began between your messages. That can change \
                      files: your message waits until it is over. /stop ends it, /keep lets it go \
                      on, Ctrl-C stops waiting)\n";

// ⚠ An agent can go to work with no message sent: by the protocol that is its
// session's own work, which no list of what goes on beside it names. It can
// change files like any other: it is said as it begins, a message to another
// agent waits for it, no other chat has the folder meanwhile, and its end is
// said once.
#[test]
fn work_an_agent_begins_between_messages_is_waited_for() {
    let checkout = Checkout::new();
    let (said, ends_it) = (checkout.0.join("said"), checkout.0.join("ends-it"));
    let to = checkout.0.join("to-other");
    let other = turns(
        &to,
        opening_as("Other", serde_json::Value::Null),
        vec![vec![chunk("ONE")]],
    );
    let mut steps = opening_v2("Fake");
    steps.extend([
        prompt("build"),
        taken(3, "u1"),
        state("running", None),
        says("a1", "Built."),
        state_beside("idle", json!([])),
        // No message has come: this is work of its own.
        state_beside("running", json!([])),
        shell(&format!(": >'{}'", said.display())),
        shell(&format!(
            "until [ -e '{}' ]; do /bin/sleep 0.02; done",
            ends_it.display()
        )),
        state_beside("idle", json!([])),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in_among(
        &checkout,
        steps,
        vec![("other-acp", "Other", other)],
        vec![
            typing("> ", "build"),
            then("> ", || {
                told_by_now(&said);
                vec![line("/other look at it")]
            }),
            then(ITSELF, || {
                assert!(support::prompts(&to).is_empty());
                assert!(!free(&checkout));
                std::fs::write(&ends_it, "").unwrap();
                vec![]
            }),
            typing("yes or no? ", "yes"),
            ends(),
        ],
    );
    let all = format!("{drawn}\n{hints}");
    held.unwrap_or_else(|error| panic!("{error:#}: {all}"));
    let waits = format!("(Fake still has this going {ITSELF}");
    assert_eq!(hints.matches(&waits).count(), 1, "{all}");
    let over = hints.find("(nothing goes on in the background now: going on)\n");
    assert!(over.is_some() && hints.find(&waits) < over, "{all}");
    assert_eq!(support::prompts(&to).len(), 1, "{all}");
    let begun = "(Fake still has this going in the background: work it began between your \
                 messages)\n";
    assert_eq!(drawn.matches(begun).count(), 1, "{all}");
    let ended = "(Fake finished the work it began between your messages)\n";
    assert_eq!(drawn.matches(ended).count(), 1, "{all}");
    assert!(drawn.find(begun) < drawn.find(ended), "{all}");
}

// ⚠ A command can end with nothing more printed: no word of its call comes
// then, only that its terminal has exited. That it no longer goes on is said
// all the same, once, however it was left.
#[test]
fn a_command_that_ends_with_nothing_more_printed_is_said_to_be_over() {
    for (leaves, lists) in Leaves::each() {
        let checkout = Checkout::new();
        let (said, ends_it) = (checkout.0.join("said"), checkout.0.join("ends-it"));
        let over = checkout.0.join("over");
        let (held, drawn, hints, _) = chat_in_among(
            &checkout,
            leaving("Fake", (leaves, lists), &said, &ends_it, Then4::Silent),
            Vec::new(),
            vec![
                typing("> ", "build"),
                then("> ", || {
                    told_by_now(&said);
                    std::fs::write(&ends_it, "").unwrap();
                    told_by_now(&over);
                    vec![Event::InputClosed]
                }),
            ],
        );
        let all = format!("{leaves:?}, lists {lists}: {drawn}\n{hints}");
        held.unwrap_or_else(|error| panic!("{error:#}: {all}"));
        assert_eq!(said_to_go_on(&drawn, "make serve"), 1, "{all}");
        let ended = "(Fake no longer has this going in the background)\n$ make serve\n";
        assert_eq!(drawn.matches(ended).count(), 1, "{all}");
        assert_eq!(
            drawn.matches("no longer has this going").count(),
            1,
            "{all}"
        );
    }
}

// ⚠ What the person lets be is that work, not all that is ever called so: once
// it is over, the next of its name is waited for like any other.
#[test]
fn what_was_let_be_is_waited_for_when_it_begins_anew() {
    let checkout = Checkout::new();
    let marks =
        ["said", "ends-it", "said-again", "ends-it-again"].map(|name| checkout.0.join(name));
    let [said, ends_it, said_again, ends_again] = &marks;
    let to = checkout.0.join("to-other");
    let other = turns(
        &to,
        opening_as("Other", serde_json::Value::Null),
        vec![vec![chunk("ONE")], vec![chunk("TWO")]],
    );
    let serves = |terminal: &str| {
        json!({ "title": "Serve", "kind": "execute", "status": "in_progress",
            "rawInput": { "command": "make serve" },
            "content": [{ "type": "terminal", "terminalId": terminal }] })
    };
    let listed = |terminal: &str| json!([{ "type": "terminal", "terminalId": terminal }]);
    let waits_for = |path: &Path| {
        shell(&format!(
            "until [ -e '{}' ]; do /bin/sleep 0.02; done",
            path.display()
        ))
    };
    let says_so = |path: &Path| shell(&format!(": >'{}'", path.display()));
    let mut steps = opening_v2("Fake");
    steps.extend([
        prompt("build"),
        taken(3, "u1"),
        state("running", None),
        tells_call(true, true, "t1", serves("x")),
        tells_call(true, false, "t1", json!({ "status": "completed" })),
        says("a1", "It serves."),
        state_beside("idle", listed("x")),
        says_so(said),
        waits_for(ends_it),
        // The one that was let be ends, and another of its name begins.
        exits("x"),
        state_beside("idle", json!([])),
        tells_call(true, true, "t2", serves("y")),
        tells_call(true, false, "t2", json!({ "status": "completed" })),
        state_beside("idle", listed("y")),
        says_so(said_again),
        waits_for(ends_again),
        exits("y"),
        state_beside("idle", json!([])),
        Step::UntilInputCloses,
    ]);
    let (held, drawn, hints, _) = chat_in_among(
        &checkout,
        steps,
        vec![("other-acp", "Other", other)],
        vec![
            typing("> ", "build"),
            then("> ", || {
                told_by_now(said);
                vec![line("/other look at it")]
            }),
            typing(SERVES, "/keep"),
            typing("yes or no? ", "yes"),
            then("> ", || {
                std::fs::write(ends_it, "").unwrap();
                told_by_now(said_again);
                vec![line("and again")]
            }),
            then(SERVES, || {
                assert_eq!(support::prompts(&to).len(), 1);
                std::fs::write(ends_again, "").unwrap();
                vec![]
            }),
            ends(),
        ],
    );
    let all = format!("{drawn}\n{hints}");
    held.unwrap_or_else(|error| panic!("{error:#}: {all}"));
    assert_eq!(hints.matches(WAITS).count(), 2, "{all}");
    assert_eq!(support::prompts(&to).len(), 2, "{all}");
    assert!(drawn.ends_with("TWO\n"), "{all}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_reviewer_restarted_after_mode_loss_reports_the_unsent_message() {
    for switched in [false, true] {
        let left = Left::new();
        let opens = || opening_offering(with_modes("plan"));
        let fake = turns(
            &left.checkout.0.join("to-fake"),
            opens(),
            vec![left.leaves()],
        );
        let to = left.checkout.0.join("to-review");
        let review = turns(&to, opens(), vec![vec![chunk("ok")]]);
        let mut others = vec![("fake", "Fake", review)];
        let mut thens = vec![
            typing("> ", "/reviewer first"),
            typing("yes or no? ", "yes"),
        ];
        if switched {
            let other = turns(
                &left.checkout.0.join("to-other"),
                opening_as("Other", json!(null)),
                vec![vec![chunk("ok")]],
            );
            others.insert(0, ("other-acp", "Other", other));
            thens.extend([
                typing("> ", "@other write"),
                typing(WAITS, "/keep"),
                typing("yes or no? ", "yes"),
            ]);
        }
        thens.extend([
        then("> ", move || {
            let update =
                json!({"sessionUpdate":"config_option_update","configOptions":with_modes("auto")});
            vec![
                Event::Agent(
                    0,
                    Incoming::Notification {
                        method: "session/update".to_owned(),
                        params: json!({"sessionId":"s1","update":update}),
                    },
                ),
                line(if switched { "@fake next-review" } else { "next-review" }),
            ]
        }),
        typing(WAITS, "/stop"),
        typing("> ", if switched { "/reviewer @fake resend" } else { "resend" }),
        typing("yes or no? ", "yes"),
        ends(),
    ]);
        let (held, _, hints, record) = chat_with_modes(
            &left.checkout,
            fake,
            others,
            thens,
            Some(&review::configured()),
        );
        held.unwrap_or_else(|why| panic!("{why:#}\n{hints}"));
        assert!(!left.runs());
        if switched {
            assert!(
                hints
                    .contains("nothing was sent, still Other. Resend with /reviewer @fake MESSAGE"),
                "{hints}"
            );
        } else {
            assert!(
                hints.contains("nothing was sent. Send the message again to check review mode"),
                "{hints}"
            );
        }
        assert!(!record.contains("next-review"));
        let sent = support::prompts(&to);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].last().unwrap(), "resend");
    }
}
