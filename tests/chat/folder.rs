//! One agent of one chat works in a folder at a time: who waits, for whom, and
//! how that ends.

use std::fs::{File, TryLockError};
use std::path::Path;

use super::notes::{between, in_turn, part};
use super::*;

/// The folder of `checkout`, held as another chat holds it. ⚠ It is let go of
/// by unlocking it: a program that another test starts has the file too, for a
/// moment.
fn hold(checkout: &Checkout) -> File {
    let lock = File::open(checkout.work()).unwrap();
    lock.try_lock().unwrap();
    lock
}

/// The word that the chat 17-88 says of the folder of `checkout`: the file it
/// is in.
fn word_of(checkout: &Checkout, goes: serde_json::Value) -> PathBuf {
    let mut word = json!({
        "chat": "17-88",
        "folder": checkout.work().canonicalize().unwrap(),
        "since": 1,
    });
    for (key, value) in goes.as_object().unwrap() {
        word[key] = value.clone();
    }
    let words = checkout.0.join("folders");
    std::fs::create_dir_all(&words).unwrap();
    let path = words.join("17-88.json");
    std::fs::write(&path, word.to_string()).unwrap();
    path
}

/// Whether nobody works in the folder of `checkout`.
pub(super) fn free(checkout: &Checkout) -> bool {
    let lock = File::open(checkout.work()).unwrap();
    match lock.try_lock() {
        Ok(()) => {
            lock.unlock().unwrap();
            true
        }
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(why)) => panic!("{why}"),
    }
}

const STOPS: &str = "Ctrl-C stops waiting)\n";

// A message waits for another chat's agent to be done in the folder, who that
// is being said; then it goes. The folder is this chat's while its agent works,
// and nobody's once that is over.
#[test]
fn a_message_waits_until_the_folder_is_free() {
    let checkout = Checkout::new();
    let other = hold(&checkout);
    let word = word_of(&checkout, json!({ "agent": "Codex" }));
    let looks = format!(
        "/bin/cat '{}' >'{}'",
        checkout.0.join("folders").join("one.json").display(),
        checkout.0.join("seen").display()
    );
    let came = between(
        &checkout,
        vec![vec![shell(&looks), chunk("ANSWER")]],
        vec![],
        vec![
            typing("> ", "hello"),
            then(STOPS, || {
                // It has not been sent: no agent is at work twice over.
                assert_eq!(support::prompts(&checkout.0.join("to-fake")).len(), 0);
                std::fs::remove_file(&word).unwrap();
                other.unlock().unwrap();
                vec![]
            }),
            then("> ", || {
                assert!(free(&checkout));
                vec![Event::InputClosed]
            }),
        ],
    );
    let goes = "(Codex is at work in this folder, in chat 17-88, begun ";
    let since = part(&came.hints, goes, STOPS);
    assert!(
        since.ends_with(" ago: your message waits until that is over. "),
        "{since}"
    );
    assert!(came.hints.contains("(the folder is free: going on)\n"));
    assert_eq!(came.fake, [["hello"]]);
    // What this one says meanwhile, for others to show.
    let seen = std::fs::read_to_string(checkout.0.join("seen")).unwrap();
    let seen: serde_json::Value = serde_json::from_str(&seen).unwrap();
    assert_eq!(seen["chat"], "one");
    assert_eq!(seen["agent"], "Fake");
    assert_eq!(seen["processes"].as_array().unwrap().len(), 1);
    let left = std::fs::read_dir(checkout.0.join("folders")).unwrap();
    assert_eq!(left.count(), 0);
}

// Who would not wait is sent nowhere, and the chat goes on: with Ctrl-C, for a
// first message, for one that has had its yes, and for files to put back.
#[test]
fn who_waits_for_a_folder_can_stop() {
    let checkout = Checkout::new();
    let interrupts = || then(STOPS, || vec![Event::Interrupt]);
    let held = std::cell::RefCell::new(None);
    let holds = || *held.borrow_mut() = Some(hold(&checkout));
    let lets_go = || held.borrow_mut().take().unwrap().unlock().unwrap();
    let came = between(
        &checkout,
        vec![vec![
            shell("printf 'made\\n' >made.txt"),
            reports("made.txt", None, "made\n"),
            chunk("ANSWER"),
        ]],
        vec![],
        vec![
            then("> ", || {
                holds();
                vec![line("sent nowhere")]
            }),
            interrupts(),
            then("> ", || {
                // Nor does it keep its place among those that wait.
                let words = std::fs::read_dir(checkout.0.join("folders")).unwrap();
                assert_eq!(words.count(), 0);
                lets_go();
                vec![line("make it")]
            }),
            typing("> ", "/other look at it"),
            // While the question stands nobody has the folder.
            then("yes or no? ", || {
                holds();
                vec![line("yes")]
            }),
            interrupts(),
            typing("> ", "/undo"),
            typing("yes or no? ", "yes"),
            interrupts(),
            then("> ", || {
                assert_eq!(checkout.read("made.txt").as_deref(), Some("made\n"));
                lets_go();
                vec![Event::InputClosed]
            }),
        ],
    );
    assert_eq!(came.fake, [["make it"]]);
    assert!(came.other.is_empty(), "{:?}", came.other);
    let said = came.hints.matches("(no longer waiting: it was not sent)\n");
    assert_eq!(said.count(), 2, "{}", came.hints);
    assert!(
        came.hints
            .contains("(no longer waiting: nothing was put back)\n"),
        "{}",
        came.hints
    );
    // Nothing says who has it: this one is held with no word of whom.
    assert!(
        came.hints.contains(
            "(another chat is at work in this folder, one around it or one in it: your message \
             waits until that is over. Ctrl-C stops waiting)\n"
        ),
        "{}",
        came.hints
    );
    assert!(came.drawn.contains("(nothing was sent; still Fake)\n"));
    assert!(!came.record.contains("sent nowhere"), "{}", came.record);
}

// Of those that wait for a folder the first to ask goes first, though another is
// there to take it: a chat whose person typed ahead keeps nobody out for long.
#[test]
fn a_message_lets_whoever_asked_before_go_first() {
    let checkout = Checkout::new();
    let word = word_of(&checkout, json!({ "agent": "Codex", "waits": "0" }));
    let (work, sent) = (checkout.work(), checkout.0.join("to-fake"));
    let own = checkout.0.join("folders").join("one.json");
    let other = std::thread::spawn(move || {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let asks = || std::fs::read_to_string(&own).is_ok_and(|word| word.contains("\"waits\":\""));
        while !asks() {
            assert!(std::time::Instant::now() < until, "it never waited");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let lock = File::open(&work).unwrap();
        lock.lock().unwrap();
        // It is this one's now: what it says is no longer that it waits.
        let says = std::fs::read_to_string(&word).unwrap();
        std::fs::write(&word, says.replace(",\"waits\":\"0\"", "")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let sent = support::prompts(&sent).len();
        std::fs::remove_file(&word).unwrap();
        lock.unlock().unwrap();
        sent
    });
    let came = between(
        &checkout,
        vec![vec![chunk("ANSWER")]],
        vec![],
        in_turn(&["hello"]),
    );
    assert_eq!(
        other.join().unwrap(),
        0,
        "it was sent before the other's turn"
    );
    let said = part(
        &came.hints,
        "(Codex is at work in this folder, in chat 17-88",
        "\n",
    );
    assert!(said.ends_with(STOPS.trim_end()), "{}", came.hints);
    assert_eq!(came.fake, [["hello"]]);
}

// What a chat that was cut short had started is waited for, as it can still
// change files. Who would not wait is sent nowhere; the next to come is told.
#[test]
fn who_waits_for_the_agents_of_a_chat_that_died_can_stop() {
    let checkout = Checkout::new();
    let mut agent = std::process::Command::new("/bin/sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let goes = json!({ "agent": "Codex", "processes": [agent.id()] });
    let word = word_of(&checkout, goes);
    let came = between(
        &checkout,
        vec![vec![chunk("ANSWER")]],
        vec![],
        vec![
            typing("> ", "sent nowhere"),
            then(STOPS, || vec![Event::Interrupt]),
            then("> ", || {
                assert!(free(&checkout));
                assert!(word.exists());
                agent.kill().unwrap();
                agent.wait().unwrap();
                vec![line("hello"), Event::InputClosed]
            }),
        ],
    );
    let said = "(the agents of a chat that was cut short are ending: your message waits until \
                they have. Ctrl-C stops waiting)\n(no longer waiting: it was not sent)\n";
    assert!(came.hints.contains(said), "{}", came.hints);
    let [sent] = came.fake.as_slice() else {
        panic!("{:?}", came.fake);
    };
    let told = "Another chat was cut short while Codex was at work in this folder";
    assert!(sent[0].contains(told), "{sent:?}");
    assert_eq!(sent[1], "hello");
    assert_eq!(came.drawn.matches(told).count(), 1, "{}", came.drawn);
}

// A word to leave ends a chat that waits; what else is typed is kept until the
// message that waited is answered.
#[test]
fn what_is_typed_while_a_message_waits_is_kept_or_ends_the_chat() {
    for leaves in [false, true] {
        let checkout = Checkout::new();
        let other = hold(&checkout);
        let came = between(
            &checkout,
            vec![vec![chunk("ONE")], vec![chunk("TWO")]],
            vec![],
            vec![
                typing("> ", "first"),
                then(STOPS, || {
                    if leaves {
                        return vec![line("/quit")];
                    }
                    other.unlock().unwrap();
                    vec![line("second"), Event::InputClosed]
                }),
            ],
        );
        if leaves {
            let said = "(no longer waiting: it was not sent, and the chat ends)\n";
            assert!(came.hints.contains(said), "{}", came.hints);
            assert!(came.fake.is_empty());
        } else {
            assert_eq!(came.fake, [["first"], ["second"]]);
        }
    }
}

// Where another chat was cut short at work here, that is said once, and told to
// this chat's agent with its next message: the files may be half changed.
#[test]
fn a_chat_cut_short_at_work_in_the_folder_is_told_of_once() {
    let checkout = Checkout::new();
    word_of(&checkout, json!({ "agent": "Codex", "processes": [] }));
    let came = between(
        &checkout,
        vec![vec![chunk("ONE")], vec![chunk("TWO")]],
        vec![],
        in_turn(&["first", "second"]),
    );
    let told = "Another chat was cut short while Codex was at work in this folder: what it did \
                there may be half done";
    assert_eq!(came.drawn.matches(told).count(), 1, "{}", came.drawn);
    let [first, second] = came.fake.as_slice() else {
        panic!("{:?}", came.fake);
    };
    assert!(first[0].contains(told), "{first:?}");
    assert_eq!(first[1], "first");
    assert_eq!(second, &["second"]);
}

// A folder is not let go while the agent says that something goes on beside its
// turns, which can still change files; and is as soon as it says that is over.
#[test]
fn work_beside_a_turn_keeps_the_folder() {
    let checkout = Checkout::new();
    let (ends_it, left) = (checkout.0.join("ends-it"), checkout.0.join("left"));
    support::fifo(&ends_it);
    let word = checkout.0.join("folders").join("one.json");
    let mut steps = opening_v2("Fake");
    steps.extend([
        prompt("build"),
        taken(3, "u1"),
        state("running", None),
        says("a1", "It builds."),
        state_beside("idle", json!([{ "type": "tool_call", "toolCallId": "t1" }])),
        shell(&format!("read -r line <'{}'", ends_it.display())),
        state_beside("idle", json!([])),
        shell(&format!(
            "i=0; while [ -e '{word}' ] && [ $i -lt 100 ]; do /bin/sleep 0.1; i=$((i+1)); done; \
             [ -e '{word}' ] || echo over >'{}'",
            left.display(),
            word = word.display(),
        )),
        // With its only agent gone the chat ends.
        Step::Exit(0),
    ]);
    let (held, drawn, _, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "build"),
            then("> ", || {
                assert!(!free(&checkout), "it still builds");
                let word = std::fs::read_to_string(&word).unwrap();
                let word: serde_json::Value = serde_json::from_str(&word).unwrap();
                assert_eq!(
                    (&word["agent"], &word["beside"]),
                    (&json!("Fake"), &json!(true))
                );
                std::fs::write(&ends_it, "\n").unwrap();
                vec![]
            }),
        ],
    );
    assert!(held.is_err(), "{drawn}");
    assert_eq!(std::fs::read_to_string(left).unwrap(), "over\n");
}

/// What a stand-in does until the chat `one` says nothing of the folder any
/// more, which it then notes in `noted`: it has let go of it.
fn until_let_go(checkout: &Checkout, noted: &Path) -> Step {
    shell(&format!(
        "i=0; while [ -e '{word}' ] && [ $i -lt 100 ]; do /bin/sleep 0.1; i=$((i+1)); done; [ -e \
         '{word}' ] || echo over >'{}'",
        noted.display(),
        word = checkout.0.join("folders").join("one.json").display(),
    ))
}

/// What a stand-in does until the chat `one` says that it has the folder: what
/// it says is kept in `seen`, and in `after` whether `since` was there by then.
fn until_taken(checkout: &Checkout, seen: &Path, (since, after): (&Path, &Path)) -> Step {
    shell(&format!(
        "i=0; until [ -e '{word}' ] || [ $i -ge 100 ]; do /bin/sleep 0.1; i=$((i+1)); done; if [ \
         -e '{since}' ]; then echo after >'{after}'; fi; if [ -e '{word}' ]; then /bin/cat \
         '{word}' >'{seen}'; fi",
        word = checkout.0.join("folders").join("one.json").display(),
        since = since.display(),
        after = after.display(),
        seen = seen.display(),
    ))
}

/// What the chat `one` said of the folder, as a stand-in kept it in `seen`:
/// who has work going there, and whether that is beside its turns.
fn said_of_it(seen: &Path) -> (serde_json::Value, serde_json::Value) {
    let word = std::fs::read_to_string(seen).unwrap_or_default();
    let word: serde_json::Value = serde_json::from_str(&word)
        .unwrap_or_else(|why| panic!("the chat never said that it has the folder: {why}"));
    (word["agent"].clone(), word["beside"].clone())
}

// ⚠ What an agent begins by itself once its turn is over finds the folder let
// go, and no message asks for it: the chat takes it again for as long as that
// goes on, so that no other chat works there meanwhile.
#[test]
fn work_begun_beside_no_turn_takes_the_folder() {
    let checkout = Checkout::new();
    let [let_go, seen, never, after, left] =
        ["let-go", "seen", "never", "after", "left"].map(|name| checkout.0.join(name));
    let mut steps = opening_v2("Fake");
    steps.extend([
        prompt("build"),
        taken(3, "u1"),
        state("running", None),
        says("a1", "Nothing to build."),
        state_beside("idle", json!([])),
        until_let_go(&checkout, &let_go),
        state_beside("idle", json!([{ "type": "tool_call", "toolCallId": "t1" }])),
        until_taken(&checkout, &seen, (&never, &after)),
        state_beside("idle", json!([])),
        until_let_go(&checkout, &left),
        // With its only agent gone the chat ends.
        Step::Exit(0),
    ]);
    let (held, drawn, hints, _) = chat_in(&checkout, steps, vec![typing("> ", "build")]);
    assert!(held.is_err(), "{drawn}");
    // Nothing went on as the turn ended: the folder was nobody's then.
    assert_eq!(
        std::fs::read_to_string(let_go).unwrap(),
        "over\n",
        "{hints}"
    );
    assert_eq!(said_of_it(&seen), (json!("Fake"), json!(true)), "{drawn}");
    assert_eq!(std::fs::read_to_string(left).unwrap(), "over\n", "{drawn}");
    assert!(free(&checkout));
}

// Where another chat has the folder as that begins, nothing keeps the two
// apart, and nobody is kept waiting for it. The chat takes the folder once the
// other lets go, where its agent's work still goes on then.
#[test]
fn work_begun_beside_no_turn_takes_the_folder_once_it_is_free() {
    let checkout = Checkout::new();
    let [begins, seen, let_go, after, left] =
        ["begins", "seen", "other-let-go", "after", "left"].map(|name| checkout.0.join(name));
    let mut steps = opening_v2("Fake");
    steps.extend([
        prompt("build"),
        taken(3, "u1"),
        state("running", None),
        says("a1", "Nothing to build."),
        state_beside("idle", json!([])),
        shell(&format!(
            "until [ -e '{}' ]; do /bin/sleep 0.02; done",
            begins.display()
        )),
        state_beside("idle", json!([{ "type": "tool_call", "toolCallId": "t1" }])),
        until_taken(&checkout, &seen, (&let_go, &after)),
        state_beside("idle", json!([])),
        until_let_go(&checkout, &left),
        Step::Exit(0),
    ]);
    let other = std::cell::RefCell::new(None);
    let (held, drawn, hints, _) = chat_in(
        &checkout,
        steps,
        vec![
            typing("> ", "build"),
            then("> ", || {
                // Another chat takes the folder, the turn over; only then does
                // the agent begin something by itself.
                let lock = hold(&checkout);
                std::fs::write(&begins, "").unwrap();
                let let_go = let_go.clone();
                *other.borrow_mut() = Some(std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(700));
                    std::fs::write(let_go, "").unwrap();
                    lock.unlock().unwrap();
                }));
                vec![]
            }),
        ],
    );
    other.take().unwrap().join().unwrap();
    assert!(held.is_err(), "{drawn}");
    assert_eq!(said_of_it(&seen), (json!("Fake"), json!(true)), "{drawn}");
    // Not before the other chat had let go of it.
    assert_eq!(
        std::fs::read_to_string(after).unwrap(),
        "after\n",
        "{drawn}"
    );
    // Nobody waited for anything, and nothing was said of it.
    assert!(!hints.contains("waits"), "{hints}");
    assert_eq!(std::fs::read_to_string(left).unwrap(), "over\n", "{drawn}");
    assert!(free(&checkout));
}
