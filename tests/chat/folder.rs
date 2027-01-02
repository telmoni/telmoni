//! One agent of one chat works in a folder at a time: who waits, for whom, and
//! how that ends.

use std::fs::{File, TryLockError};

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

    // Losing the terminal or pressing Ctrl-C twice discards the line
    // behind this wait, even if the folder becomes free meanwhile.
    for lost in [true, false] {
        let checkout = Checkout::new();
        let other = hold(&checkout);
        let came = between(
            &checkout,
            vec![vec![]],
            vec![],
            vec![
                typing("> ", "first"),
                then(STOPS, || {
                    if lost {
                        other.unlock().unwrap();
                        vec![line("queued"), Event::Gone]
                    } else {
                        vec![line("queued"), Event::Interrupt, Event::Interrupt]
                    }
                }),
            ],
        );
        assert!(
            came.fake.is_empty() && !came.record.contains("queued"),
            "{:?}",
            came.fake
        );
    }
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
