//! What goes on beside an agent's turns keeps others waiting, for as long as it
//! does or until the person says what is to become of it.

use super::notes::{ends, turns};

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
