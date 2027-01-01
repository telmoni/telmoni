//! What a chat keeps for whoever works in it next, what it leaves out, and
//! what an agent is sent of both.

use super::*;

/// A stand-in that opens as `opening` does and does each of `turns` for a
/// prompt of its own, keeping in `kept` all it is sent.
pub(super) fn turns(
    kept: &std::path::Path,
    opening: Vec<Step>,
    turns: Vec<Vec<Step>>,
) -> Vec<Step> {
    let mut steps = vec![Step::Keep(kept.to_owned())];
    steps.extend(opening);
    for (turn, id) in turns.into_iter().zip(3..) {
        steps.push(expect(r#""method":"session/prompt""#));
        steps.extend(turn);
        steps.push(done(id, "end_turn"));
    }
    steps.push(Step::UntilInputCloses);
    steps
}

/// Types each of `lines` once the chat waits for one, a yes, a no or a wish to
/// edit where it asks; then ends the chat.
pub(super) fn in_turn(lines: &[&'static str]) -> Vec<Then<'static>> {
    let typed = lines.iter().map(|text| {
        let answers = matches!(*text, "yes" | "no" | "edit");
        typing(if answers { "yes or no? " } else { "> " }, text)
    });
    typed.chain([ends()]).collect()
}

/// Ends the chat once it waits for a line.
pub(super) fn ends() -> Then<'static> {
    then("> ", || vec![Event::InputClosed])
}

/// What a chat between Fake and Other came to: what it showed beside itself,
/// and the texts of each prompt that each of them was sent.
pub(super) struct Came {
    pub(super) drawn: String,
    pub(super) hints: String,
    pub(super) record: String,
    pub(super) fake: Vec<Vec<String>>,
    pub(super) other: Vec<Vec<String>>,
}

/// Holds a chat in `checkout` in which Fake does `first` and Other `second`, a
/// list of steps for each prompt.
pub(super) fn between(
    checkout: &Checkout,
    first: Vec<Vec<Step>>,
    second: Vec<Vec<Step>>,
    thens: Vec<Then<'_>>,
) -> Came {
    let kept = ["to-fake", "to-other"].map(|name| checkout.0.join(name));
    for kept in &kept {
        let _ = std::fs::remove_file(kept);
    }
    let first = turns(&kept[0], opening(), first);
    let second = turns(
        &kept[1],
        opening_as("Other", serde_json::Value::Null),
        second,
    );
    let (held, drawn, hints, record) =
        chat_in_among(checkout, first, vec![("other-acp", "Other", second)], thens);
    held.unwrap();
    let [fake, other] = kept.map(|kept| support::prompts(&kept));
    Came {
        drawn,
        hints,
        record,
        fake,
        other,
    }
}

/// The part of `text` from `start` up to `end`.
pub(super) fn part<'t>(text: &'t str, start: &str, end: &str) -> &'t str {
    let (_, after) = text
        .split_once(start)
        .unwrap_or_else(|| panic!("no {start:?} in {text}"));
    after.split_once(end).map_or(after, |(part, _)| part)
}

// ⚠ What was corrected or taken off never stands again because an agent says
// it once more; and where its old message is told, that it does not is said
// there.
#[test]
fn what_was_corrected_never_stands_again() {
    let checkout = Checkout::new();
    let old = "Decision: the order is id, name\nDecision: quote every field";
    let came = between(
        &checkout,
        vec![vec![chunk(old)], vec![chunk(old)]],
        vec![vec![chunk("d")]],
        in_turn(&[
            "plan it",
            "/note 1: the order is name, id",
            "/note 2 drop",
            "/note 1: something else",
            "go on",
            "/other write it",
            "yes",
        ]),
    );
    for said in [
        "(kept a decision (note 3, from #2, in the place of note 1): the order is name, id; each \
         agent is told with its next message)\n",
        "(took note 2, a decision, off: it no longer stands; each agent is told with its next \
         message)\n",
        "(note 3 took the place of note 1: /note lists them; nothing was changed)\n",
        "(⚠ this says note 1 again, which no longer stands: that stays so; ⚠ this says note 2 \
         again, which no longer stands: that stays so; /note lists them)\n",
    ] {
        assert!(came.hints.contains(said), "{said}\n{}", came.hints);
    }
    // To the agent that wrote it, and to one that reads it for the first time.
    let stands = "Decisions:\n- 3 (#2): the order is name, id\n\
                  \x20 It took the place of 1, said by Fake (#2): the order is id, name\n\
                  No longer standing, whatever is said of it below:\n\
                  - 2, said by Fake (#2): quote every field\n";
    assert!(came.fake[1][0].contains(stands), "{}", came.fake[1][0]);
    let told = &came.other[0][0];
    assert!(told.contains(stands), "{told}");
    assert!(
        told.contains(
            "- #2 Fake answered, in full:\n> Decision: the order is id, name\n\
             > Decision: quote every field\n\
             \x20 (⚠ Its decision 1 no longer stands: 3 took its place.)\n\
             \x20 (⚠ Its decision 2 no longer stands.)\n"
        ),
        "{told}"
    );
}

/// Has an agent keep what it can read of the chat in `checkout` as `name`, the
/// way it would look something up in the middle of its turn.
fn looks_up(checkout: &Checkout, name: &str) -> Step {
    let copy = checkout.0.join("shared/other-acp/one.md");
    let kept = checkout.0.join(name);
    shell(&format!("/bin/cp {} {}", copy.display(), kept.display()))
}

// What the developer keeps from an agent is in nothing it can look up, though
// it was let have all that was said around it; and it can once it may.
#[test]
fn an_agent_cannot_look_up_what_is_excluded_from_it() {
    let checkout = Checkout::new();
    let looks = |name: &str| vec![looks_up(&checkout, name), chunk("ok")];
    between(
        &checkout,
        vec![
            vec![chunk("plain words")],
            vec![chunk("The key is SECRET-ONE\nDecision: use SECRET-TWO")],
        ],
        vec![looks("without.md"), looks("with.md"), looks("again.md")],
        in_turn(&[
            "one",
            "two",
            "/exclude 4 @other",
            "/other three",
            "yes",
            "/include 4 @other",
            "four",
            "yes",
            "/exclude 4 @other",
            "five",
        ]),
    );
    let read = |name: &str| std::fs::read_to_string(checkout.0.join(name)).unwrap();
    for name in ["without.md", "again.md"] {
        let copy = read(name);
        assert!(free(&copy), "{name}: {copy}");
        assert!(copy.contains("> plain words\n"), "{name}: {copy}");
        let kept = "The developer keeps 1 message from you: the numbers left out here.\n";
        assert!(copy.contains(kept), "{name}: {copy}");
    }
    assert!(!free(&read("with.md")), "{}", read("with.md"));
}

// ⚠ An earlier version wrote all that was said into every copy. That is out of
// it before the agent it is for can read it in a chat reopened.
#[test]
fn an_older_copy_is_written_anew_before_its_agent_starts() {
    let checkout = Checkout::new();
    between(
        &checkout,
        vec![vec![chunk("plain words")]],
        vec![vec![chunk("The key is SECRET-ONE")]],
        in_turn(&["one", "/other hi", "yes"]),
    );
    let copy = checkout.0.join("shared/fake/one.md");
    std::fs::write(&copy, "all of it, with SECRET-ONE\n").unwrap();
    let kept = checkout.0.join("read.md");
    let mut steps = opening();
    let reads = format!("/bin/cp {} {}", copy.display(), kept.display());
    steps.insert(1, shell(&reads));
    steps.push(Step::UntilInputCloses);
    let (held, _, _, _) = chat_in_among(&checkout, steps, vec![], vec![ends()]);
    held.unwrap();
    let read = std::fs::read_to_string(kept).unwrap();
    assert!(free(&read) && read.contains("plain words"), "{read}");
}

const STREAM: &str = "We agreed to stream rows because the export must fit in memory.";

fn buried(sentence: &str) -> String {
    let detail = "The parser reads another row.\n".repeat(399);
    format!(
        "First detail {}\n{detail}{sentence}\n{detail}Last detail {}",
        "a".repeat(300),
        "b".repeat(300)
    )
}

fn long_gap(first: &str, size: usize) -> Vec<Vec<Step>> {
    let mut replies = vec![vec![chunk(first)]];
    for marker in ["alpha", "bravo", "delta"] {
        let first = "x".repeat(size / 2);
        let last = "y".repeat(size - marker.len() - first.len() - 1);
        replies.push(vec![chunk(&format!("{marker}{first}\n{last}"))]);
    }
    replies
}

#[test]
fn a_long_gap_restores_the_developers_correction_with_the_older_answer() {
    // Initially #3 is omitted, reduced to its beginning, or cut at 400 characters.
    // The longest correction needs space from two pastes.
    for (size, prefix) in [(13_274, 0), (13_194, 300), (13_110, 550), (13_274, 13_000)] {
        let checkout = Checkout::new();
        let correction = made(format!(
            "{}Buffer the export instead.",
            "x ".repeat(prefix / 2)
        ));
        let came = between(
            &checkout,
            vec![
                vec![chunk(&buried(STREAM))],
                vec![chunk("ok")],
                vec![chunk("ok")],
                vec![chunk("ok")],
                vec![chunk("ack")],
            ],
            vec![vec![chunk("ok")]],
            in_turn(&[
                "plan",
                correction,
                made("x".repeat(size)),
                made("y".repeat(size)),
                made("z".repeat(size)),
                "/other write it",
                "yes",
            ]),
        );
        let told = &came.other[0][0];
        assert!(part(told, "- #2 ", "\n- #3 ").contains(STREAM));
        assert!(
            told.contains(&format!("- #3 The developer, to Fake: {correction}\n")),
            "size {size}"
        );
        assert_eq!(told.matches("Buffer the export instead.").count(), 1);
        assert!(told.contains("- #5 The developer, to Fake, in short"));
        assert!(told.contains("- #9 The developer, to Fake: zzz"));
    }
}

#[test]
fn a_returning_agent_gets_the_approved_long_gap_once() {
    for edit in [false, true] {
        let checkout = Checkout::new();
        let mut lines = in_turn(&[
            "/other start",
            "/fake plan",
            "yes",
            "go on",
            "go on",
            "go on",
            "/other build",
        ]);
        lines.pop();
        if edit {
            lines.push(typing("yes or no? ", "edit"));
            let file = checkout.0.join("chats/one.handover.md");
            lines.push(then("yes or no? ", move || {
                let shown = std::fs::read_to_string(&file).unwrap();
                assert_eq!(shown.matches(STREAM).count(), 1);
                std::fs::write(&file, "Use the new plan.\n").unwrap();
                vec![line("yes")]
            }));
        }
        lines.extend(in_turn(&["yes", "/note todo: tests", "continue"]));
        let came = between(
            &checkout,
            long_gap(&buried(STREAM), 13_150),
            vec![vec![chunk("ready")], vec![chunk("ok")], vec![chunk("ok")]],
            lines,
        );
        if edit {
            assert_eq!(came.other[1], ["Use the new plan.\n", "build"]);
        } else {
            assert_eq!(came.other[1][0].matches(STREAM).count(), 1);
        }
        assert!(came.other[2][0].contains("tests"));
        assert!(!came.other[2][0].contains(STREAM));
    }
}

#[test]
fn a_long_gap_announces_retirements_that_fit_neither_history_nor_recent_notes() {
    let checkout = Checkout::new();
    let mut lines = vec![
        "start",
        "/pin Stay local.",
        "/note decision: use CSV",
        "/note decision: use tabs",
        "/note decision: stream rows",
        "/other read",
        "yes",
        "/fake plan",
        "yes",
        "/unpin 1",
        "/note 2 drop",
        "/note 3: use spaces",
        "/note 4: SECRET-ONE",
        "/exclude 14 @other",
    ];
    for id in 7..17 {
        lines.push(made(format!("/note todo: task {id}")));
        lines.push(made(format!("/note {id} drop")));
    }
    lines.extend([
        made("x".repeat(11_000)),
        made("y".repeat(13_850)),
        "/other build",
        "yes",
        "again",
    ]);
    let came = between(
        &checkout,
        vec![
            vec![chunk("ok")],
            vec![chunk("ok")],
            vec![chunk("ok")],
            vec![chunk(&"z".repeat(15_000))],
        ],
        vec![vec![chunk("ok")], vec![chunk("ok")], vec![chunk("ok")]],
        in_turn(&lines),
    );
    let first = &came.other[0][0];
    assert!(first.contains("Stay local.") && first.contains("use CSV"));
    let next = &came.other[1][0];
    assert!(next.contains("3 earlier ones are in the copy"));
    assert!(next.contains("use spaces") && next.contains("It took the place of 3"));
    assert!(!next.contains("Note 3 no longer stands."));
    assert!(!next.contains("6 took its place"));
    assert!(free(next) && free(&copy_of_other(&checkout)));
    for id in [1, 2, 4] {
        assert_eq!(
            next.matches(&format!("Note {id} no longer stands."))
                .count(),
            1
        );
    }
    assert_eq!(came.other[2], ["again"]);
}

#[test]
fn a_long_gap_keeps_a_correction_cut_from_a_shortened_reply() {
    let checkout = Checkout::new();
    // Higher-ranked lines crowd the correction out of the quotation.
    let mut middle = String::from("Decision 1: JSON (reason: preserve types)");
    for i in 0..16 {
        middle.push_str(&format!("\nWe agreed because we must preserve row {i}."));
    }
    let mut replies = vec![vec![chunk("Decision: CSV")], vec![chunk(&buried(&middle))]];
    // Newer proposals also fill the space for notes from agents.
    for turn in 0..3 {
        let items: String = (0..12)
            .map(|i| format!("To do: item {turn}-{i} {}\n", "a".repeat(390)))
            .collect();
        replies.push(vec![chunk(&items)]);
    }
    let came = between(
        &checkout,
        replies,
        vec![vec![chunk("ok")], vec![chunk("ok")], vec![chunk("ok")]],
        in_turn(&[
            "plan",
            "/other check",
            "yes",
            "/fake revise",
            "yes",
            "more",
            "more",
            "more",
            "/other write it",
            "yes",
            "again",
        ]),
    );
    assert!(came.other[0][0].contains("1, said by Fake (#2): CSV"));
    let told = &came.other[1][0];
    assert!(told.contains("earlier notes that agents gave left out"));
    assert!(told.contains("- #6 Fake answered, in short"));
    assert!(told.contains("2, said by Fake (#6): JSON (reason: preserve types)"));
    assert!(told.contains("It took the place of 1, said by Fake (#2): CSV"));
    assert!(!told.contains("Note 1 no longer stands."));
    assert_eq!(came.other[2], ["again"]);
}

/// A checkout whose chat holds what Other is not to have: an answer of Fake's
/// with a secret, what the chat kept of that, and the file it changed and
/// committed. After it come the lines `before` that is excluded, and the `rest`.
fn excluding(
    before: &[&'static str],
    rest: &[&'static str],
    second: Vec<Vec<Step>>,
) -> (Checkout, Came) {
    let checkout = Checkout::new();
    let first = vec![
        edit("hidden-file.txt", None, "x\n"),
        shell(
            "/usr/bin/git add hidden-file.txt && /usr/bin/git -c user.name=F -c \
             user.email=f@example.invalid commit --quiet -m made",
        ),
        chunk("The key is SECRET-ONE\nDecision: use SECRET-TWO"),
    ];
    let mut lines = vec!["look into it"];
    lines.extend(before);
    lines.push("/exclude 2 @other");
    lines.extend(rest);
    let came = between(
        &checkout,
        vec![first, vec![chunk("fine")], vec![chunk("more")]],
        second,
        in_turn(&lines),
    );
    (checkout, came)
}

/// What no text may hold that went to Other.
const EXCLUDED: [&str; 4] = ["SECRET-ONE", "SECRET-TWO", "SECRET-THREE", "hidden-file"];

/// Whether `text` holds nothing that was kept from Other.
fn free(text: &str) -> bool {
    !EXCLUDED.iter().any(|secret| text.contains(secret))
}

// ⚠ What is excluded for an agent is in nothing it is sent or told to read:
// not in what happened, nor among what stands, nor in word of what was kept
// from it, nor the files; also where the message is tried again, and in a chat
// reopened. An agent it is not kept from has all of it.
#[test]
fn what_is_excluded_reaches_its_agent_by_no_way() {
    // Its first process ends in its first turn.
    let fails = vec![shell("[ -e ../ran ] || { : >../ran; exit 1; }"), chunk("d")];
    let (checkout, came) = excluding(
        &["/note decision: that is SECRET-THREE (#2)"],
        &[
            "/other review it",
            "yes",
            "/retry",
            "yes",
            "/fake go on",
            "yes",
        ],
        vec![fails],
    );
    for said in [
        "(#2 is kept from Other: out of every hand-over, and out of the copy of the chat an \
         agent can read)\n(what came from there goes with it: note 1, 2)\n",
        "? Send this to Other? yes sends it; edit lets you change it first; no cancels the \
         retry\n",
    ] {
        assert!(came.hints.contains(said), "{said}\n{}", came.hints);
    }
    assert_eq!(
        came.other.len(),
        2,
        "sent, and tried again: {:?}",
        came.other
    );
    for sent in &came.other {
        let told = sent.concat();
        assert!(free(&told), "{told}");
        assert!(
            told.contains("(2 messages left out here: the developer keeps them from you)\n"),
            "{told}"
        );
        assert!(!told.contains("What stands"), "{told}");
    }
    let copy = checkout.0.join("shared/other-acp/one.md");
    let read = || std::fs::read_to_string(&copy).unwrap();
    assert!(free(&read()), "{}", read());
    assert!(
        read().contains("The developer keeps 2 messages from you: the numbers left out here.\n"),
        "{}",
        read()
    );
    // The one it was not kept from wrote it, and its copy has it.
    let whole = std::fs::read_to_string(checkout.0.join("shared/fake/one.md")).unwrap();
    assert!(!free(&whole), "{whole}");

    // Reopened, with new sessions that know nothing yet.
    let came = between(
        &checkout,
        vec![vec![chunk("e")]],
        vec![vec![chunk("f")], vec![chunk("g")]],
        in_turn(&[
            "/other once more",
            "yes",
            "/include 2 @other",
            "and with it",
            "yes",
        ]),
    );
    let [without, with] = came.other.as_slice() else {
        panic!("{:?}", came.other);
    };
    assert!(free(&without.concat()), "{without:?}");
    assert!(
        came.hints
            .contains("(#2 can go to Other again: with your next message, where it was missed)\n"),
        "{}",
        came.hints
    );
    // It is sent what it had missed for that, and that alone.
    let told = with.concat();
    assert!(
        told.contains("- #2 Fake answered, in full:\n> The key is SECRET-ONE\n"),
        "{told}"
    );
    for kept in EXCLUDED {
        assert!(told.contains(kept), "{kept}\n{told}");
    }
    assert!(!told.contains("look into it"), "{told}");
    assert!(!free(&read()), "{}", read());
}

// What an agent has in its session already cannot be taken back, which is
// said; a message no chat has is named, and nothing is excluded with it.
#[test]
fn excluding_says_what_it_cannot_do() {
    let (_, came) = excluding(
        &[],
        &[
            "/exclude 1 2 @fake",
            "/exclude 1-9",
            "/exclude 1 @nobody",
            "/exclude @other",
            "/include 1-2 @fake",
            "/note decision: mine",
            "/thread",
        ],
        vec![],
    );
    for said in [
        "(#1 and #2 are kept from Fake: out of every hand-over, and out of the copy of the chat \
         an agent can read)\n(what came from there goes with it: note 1)\n",
        "(⚠ Fake already has some of that in its session here, which cannot be taken back: it gets a \
         new one once it is started again)\n",
        "(no message #9 here: /thread lists them; nothing was changed)\n",
        "(no agent or model is called `nobody`: /model lists them; nothing was sent)\n\
         (nothing was changed of what they are told)\n",
        "(/exclude 3 5-7 @<name> keeps those messages from that agent, and without a name from \
         every one: /thread lists them)\n",
        // ⚠ Its source is only guessed at, so it is kept from none for that.
        "(kept a decision (note 2): mine; each agent is told with its next message)\n",
        "#1 you to Fake: look into it\n\
         #2 Fake: The key is SECRET-ONE (and 1 more line) (kept from Other)\n\
         #3 told: The developer keeps a decision (note 2): mine\n",
    ] {
        assert!(came.hints.contains(said), "{said}\n{}", came.hints);
    }
}

// What an agent would be sent can be changed before it goes, for an agent that
// comes back to the chat too: it is shown again as it was changed, and only
// that is sent.
#[test]
fn a_hand_over_can_be_changed_before_it_is_sent() {
    let checkout = Checkout::new();
    let file = checkout.0.join("chats/one.handover.md");
    let edited = |text: &'static str| {
        let file = file.clone();
        then("yes or no? ", move || {
            let there = std::fs::read_to_string(&file).unwrap();
            assert!(
                there.contains("- #2 Fake answered, in full:\n> a\n"),
                "{there}"
            );
            std::fs::write(&file, text).unwrap();
            vec![line("yes")]
        })
    };
    let mut thens = in_turn(&["one", "/other two", "edit"]);
    thens.pop();
    thens.push(edited("only this\n"));
    thens.extend([typing("yes or no? ", "yes"), typing("> ", "/fake three")]);
    // Taken back whole: only the message goes.
    thens.push(typing("yes or no? ", "edit"));
    thens.push(then("yes or no? ", || {
        std::fs::write(&file, "\n").unwrap();
        vec![line("yes")]
    }));
    thens.extend([typing("yes or no? ", "yes"), typing("> ", "/other four")]);
    // And a no sends nothing, and leaves no file behind.
    thens.extend([typing("yes or no? ", "edit"), typing("yes or no? ", "no")]);
    thens.push(ends());
    let came = between(
        &checkout,
        vec![vec![chunk("a")], vec![chunk("b")]],
        vec![vec![chunk("c")]],
        thens,
    );
    assert_eq!(came.other, [["only this\n", "two"]]);
    assert_eq!(came.fake, [vec!["one"], vec!["three"]]);
    // Each that was changed got through: none is written anew.
    assert!(!came.hints.contains("written anew"), "{}", came.hints);
    assert!(!file.exists());
    for said in [
        &*format!(
            "(change it in {}, save it, and answer yes to see it as it would go. What you take \
             out there is still in the copy of the chat that Other can read: /exclude keeps a \
             message out of both)\n",
            file.display()
        ),
        "With your changes, this would go before the message:\n  | only this\n\
         Your message:\n  | two\n? Send it to Other? ",
        "(with your changes nothing goes before your message)\nYour message:\n  | three\n\
         ? Send it to Fake? ",
        "(nothing was sent; still Fake)\n",
    ] {
        assert!(
            came.hints.contains(said) || came.drawn.contains(said),
            "{said}\n{}\n{}",
            came.drawn,
            came.hints
        );
    }
    let rows = lines_of_record(&came.record);
    let kept: Vec<_> = rows
        .iter()
        .filter(|row| row.get("context").is_some())
        .collect();
    assert_eq!(
        kept,
        [
            &json!({ "change": 1, "context": "only this\n" }),
            &json!({ "change": 2, "context": null }),
        ]
    );

    // Nor does a chat that ends with the question open.
    let mut thens = in_turn(&["/other four", "edit"]);
    thens.pop();
    thens.push(then("yes or no? ", || {
        assert!(file.exists());
        vec![Event::InputClosed]
    }));
    let came = between(&checkout, vec![], vec![], thens);
    let said = "(the message shown for a yes was not sent)\n";
    assert!(came.hints.contains(said), "{}", came.hints);
    assert!(!file.exists());
}

/// What was quoted under `heading`, line by line.
fn quoted(shown: &str, heading: &str) -> String {
    let lines = part(shown, &format!("{heading}\n"), "\nYour message:\n").lines();
    lines
        .map(|line| format!("{}\n", line.strip_prefix("  | ").unwrap()))
        .collect()
}

// ⚠ All that goes before a message is one text, which the person is shown and
// can change: also the word that their message says again what no longer stands.
// Nothing goes that they were not shown.
#[test]
fn all_that_goes_before_a_message_is_shown_and_can_be_changed() {
    let heading = "Before your message, Other would be sent this to catch it up:";
    let warned = "says decision 1 again, which no longer stands: 2 took its place";
    let lines = [
        "start",
        "/note decision: use C++",
        "/note 1: use Rust",
        "/other Decision: use C++",
    ];
    let checkout = Checkout::new();
    let answers = || vec![vec![chunk("ok")], vec![chunk("fine")]];
    let came = between(
        &checkout,
        answers(),
        vec![vec![chunk("b")]],
        in_turn(&[&lines[..], &["yes"]].concat()),
    );
    let [sent] = came.other.as_slice() else {
        panic!("{:?}", came.other);
    };
    let [before, message] = sent.as_slice() else {
        panic!("{sent:?}");
    };
    assert_eq!(message, "Decision: use C++");
    assert!(before.contains(warned), "{before}");
    assert_eq!(*before, quoted(&came.hints, heading));
    // What is kept of it is what went.
    let rows = lines_of_record(&came.record);
    let of = |key: &str| rows.iter().find_map(|row| row.get(key).cloned()).unwrap();
    assert_eq!(of("handoff")["context"], json!(before));

    // Taken out, none of it goes.
    let checkout = Checkout::new();
    let file = checkout.0.join("chats/one.handover.md");
    let mut thens = in_turn(&[&lines[..], &["edit"]].concat());
    thens.pop();
    thens.push(then("yes or no? ", || {
        let there = std::fs::read_to_string(&file).unwrap();
        assert!(there.contains(warned), "{there}");
        std::fs::write(&file, "").unwrap();
        vec![line("yes")]
    }));
    thens.extend([typing("yes or no? ", "yes"), ends()]);
    let came = between(&checkout, answers(), vec![vec![chunk("b")]], thens);
    assert_eq!(came.other, [["Decision: use C++"]], "{}", came.hints);
}

// How much of its context an agent has left is said before a hand-over is sent
// to it, with how much that would take of it.
#[test]
fn a_hand_over_says_how_much_context_its_agent_has_left() {
    let checkout = Checkout::new();
    let used = update("usage_update", json!({ "used": 90_000, "size": 100_000 }));
    let came = between(
        &checkout,
        vec![vec![chunk("a"), used], vec![chunk("b")]],
        vec![vec![chunk("c")]],
        in_turn(&["one", "/other two", "yes", "/fake three", "yes"]),
    );
    let asked = part(&came.hints, "Before your message, Fake would", "yes or no?");
    let room = asked.lines().find(|line| line.starts_with('('));
    assert!(
        room.is_some_and(|line| line.contains("10.0k")),
        "{room:?} in {asked}"
    );
    // Nothing is guessed of one that has not said.
    let asked = part(
        &came.hints,
        "Before your message, Other would",
        "yes or no?",
    );
    assert!(!asked.lines().any(|line| line.starts_with('(')), "{asked}");
}

// ⚠ A message that is tried again has a number of its own there: it is kept
// from whom the one before was.
#[test]
fn a_message_tried_again_is_kept_from_whom_it_was() {
    let checkout = Checkout::new();
    let fails = vec![shell("[ -e ../ran ] || { : >../ran; exit 1; }"), chunk("d")];
    let came = between(
        &checkout,
        vec![vec![chunk("hello")], vec![chunk("fine")]],
        vec![fails],
        in_turn(&[
            "say hello",
            "/other the key is SECRET-ONE",
            "yes",
            "/exclude 3 @fake",
            "/retry",
            "yes",
            "/fake go on",
            "yes",
        ]),
    );
    let told = came.fake[1].concat();
    assert!(free(&told), "{told}");
    assert!(told.contains("- #6 Other answered"), "{told}");
    assert!(
        came.hints.contains("(#5 is kept from Fake, as #3 is)\n"),
        "{}",
        came.hints
    );
}

// ⚠ What the person keeps to be done, or answered, stands until they say that it
// is: an agent's word for it is told beside it, and settles nothing.
#[test]
fn an_agent_only_says_that_what_the_person_keeps_is_done() {
    let checkout = Checkout::new();
    let says = "Done 1: I did.\nDone 2: it is utf-8\nDone: Never push to MAIN!";
    let came = between(
        &checkout,
        vec![vec![chunk(says)], vec![chunk("ok")]],
        vec![vec![chunk("d")]],
        in_turn(&[
            "/note todo: run the tests on Windows",
            "/note question: which encoding does it have?",
            "/note todo: never push to main",
            "go",
            "/note 2 done",
            "/note",
            "/other go on",
            "yes",
        ]),
    );
    for said in [
        "(this says that your notes 1, 2 and 3 are done, which stand until you say so: /note 1 \
         done marks the first; /note lists them)\n",
        "To do\n  1. run the tests on Windows (#1) (done, says Fake in #5)\n  3. never push to \
         main (#3) (done, says Fake in #5)\n",
        "No longer standing\n  2. which encoding does it have? (#2) [answered by #5]\n",
    ] {
        assert!(came.hints.contains(said), "{said}\n{}", came.hints);
    }
    let told = came.other[0].concat();
    assert!(
        told.contains(
            "To do:\n- 1 (#1): run the tests on Windows (done, says Fake in #5)\n- 3 (#3): never \
             push to main (done, says Fake in #5)\n"
        ),
        "{told}"
    );
    assert!(!told.contains("Open questions:"), "{told}");
}

// What an agent said and the person says again is theirs from then on, in a
// message as by `/note`: no agent puts anything in its place.
#[test]
fn what_the_person_says_again_is_theirs() {
    for says in [
        "Decision: the table is called users",
        "/note decision: The table is called `users`",
    ] {
        let checkout = Checkout::new();
        let message = !says.starts_with('/');
        let mut first = vec![vec![chunk("Decision: the table is called users")]];
        first.extend(message.then(|| vec![chunk("ok")]));
        first.push(vec![chunk("Decision 1: the table is called accounts")]);
        let came = between(
            &checkout,
            first,
            vec![vec![chunk("d")]],
            in_turn(&["name it", says, "go on", "/other write it", "yes"]),
        );
        let told = came.other[0].concat();
        assert!(
            told.contains("Decisions:\n- 1 (#2): the table is called users\n"),
            "{told}"
        );
        let says = match message {
            true => "(note 1 is yours now; ",
            false => "(confirmed note 1, a decision; ",
        };
        assert!(came.hints.contains(says), "{}", came.hints);
        assert!(
            came.hints.contains("(this would change your note 1, "),
            "{}",
            came.hints
        );
    }
}

// ⚠ What the person corrected does not stand again because they type it once
// more: they are told what stands in its place, also where that was corrected
// in turn, and how to put it back. What they took off is kept again, with word
// of that. A list of the chat's messages
// says of an old one that what it settled no longer stands.
#[test]
fn what_the_person_corrected_does_not_stand_again_unasked() {
    let checkout = Checkout::new();
    let came = between(
        &checkout,
        vec![vec![chunk("a")]],
        vec![],
        in_turn(&[
            "plan it",
            "/note decision: use spaces",
            "/note 1: use tabs",
            "/note decision: Use  SPACES.",
            "/note",
            "/thread",
            "/thread 3",
            "/note 2: use spaces",
            "/note decision: use tabs",
            "/note decision: quote fields",
            "/note 4 drop",
            "/note decision: quote fields",
            "/note",
        ]),
    );
    let shown = format!("{}\n{}", came.drawn, came.hints);
    for said in [
        "(note 1 said that, and note 2 stands in its place: /note 2: Use  SPACES. puts it back; \
         nothing was kept)\n",
        "(kept a decision (note 3, from #2, in the place of note 2): use spaces; each agent is \
         told with its next message)\n",
        "(note 2 said that, and note 3 stands in its place: /note 3: use tabs puts it back; \
         nothing was kept)\n",
        "(kept a decision (note 5, from #2): quote fields; each agent is told with its next \
         message; note 4 said that, and no longer stands)\n",
    ] {
        assert!(came.hints.contains(said), "{said}\n{shown}");
    }
    // Before it was put back, only what took its place stood.
    let first = part(&shown, "Decisions\n", "\n> ");
    assert_eq!(
        first,
        "  2. use tabs (#2)\nNo longer standing\n  1. use spaces (#2) [note 2 took its place]"
    );
    for said in [
        "#3 told: The developer keeps a decision (note 1, from #2): use spaces (its decision 1 \
         no longer stands)\n",
        "  | The developer keeps a decision (note 1, from #2): use spaces\n(⚠ Its decision 1 no \
         longer stands: 2 took its place.)\n",
    ] {
        assert!(shown.contains(said), "{said}\n{shown}");
    }
}

/// A line made for one test, as one that is typed.
fn made(line: String) -> &'static str {
    Box::leak(line.into_boxed_str())
}

/// What Other reads of the chat in `checkout`.
fn copy_of_other(checkout: &Checkout) -> String {
    std::fs::read_to_string(checkout.0.join("shared/other-acp/one.md")).unwrap()
}

// A message that said what stood then is marked once that no longer stands;
// and /unpin with a note's number takes off a pinned instruction, never the
// pin of another message: whose pin that is, and how it comes off, is said.
#[test]
fn a_message_that_repeated_a_decision_is_marked_once_that_is_corrected() {
    let checkout = Checkout::new();
    let came = between(
        &checkout,
        vec![vec![chunk("Decision: spaces")]],
        vec![vec![chunk("Decision: spaces")]],
        in_turn(&[
            "start",
            "/other go",
            "yes",
            "/pin 4",
            "/unpin 2",
            "/note 1: tabs",
            "/thread",
        ]),
    );
    for said in [
        "(note 2 is the pin of #4: /unpin 4 takes that off; nothing was changed)\n",
        "#4 Other: Decision: spaces (pinned; says decision 1 again, which no longer stands)\n",
    ] {
        assert!(came.hints.contains(said), "{said}\n{}", came.hints);
    }
}

#[test]
fn a_retry_cannot_send_its_own_excluded_message() {
    let checkout = Checkout::new();
    let fails = vec![shell("[ -e ../ran ] || { : >../ran; exit 1; }"), chunk("d")];
    let came = between(
        &checkout,
        vec![vec![chunk("hello")]],
        vec![fails],
        in_turn(&[
            "start",
            "/other SECRET-ONE",
            "yes",
            "/exclude 3 @other",
            "/retry",
        ]),
    );
    assert_eq!(came.other.len(), 1);
    assert!(
        came.hints
            .ends_with("Use /include 3 @other-acp to allow it.)\n> "),
        "{}",
        came.hints
    );
    let came = between(
        &checkout,
        vec![],
        vec![vec![chunk("ok")]],
        in_turn(&["/retry", "/include 3 @other", "/retry", "yes"]),
    );
    assert!(
        came.hints
            .contains("nothing was sent; #3 is kept from Other"),
        "{}",
        came.hints
    );
    assert_eq!(came.other.len(), 1);
    assert_eq!(came.other[0].last().unwrap(), "SECRET-ONE");
}

#[test]
fn excluding_after_reopening_clears_the_copy_of_an_absent_agent() {
    let checkout = Checkout::new();
    between(
        &checkout,
        vec![vec![chunk("SECRET-ONE")]],
        vec![vec![chunk("ok")]],
        in_turn(&["start", "/other go", "yes"]),
    );
    assert!(copy_of_other(&checkout).contains("SECRET-ONE"));
    let reopen = |lines: &[&'static str]| {
        let mut steps = opening();
        steps.push(Step::UntilInputCloses);
        chat_in(&checkout, steps, in_turn(lines)).0.unwrap();
    };
    let copy = checkout.0.join("shared/other-acp/one.md");
    let fake = checkout.0.join("shared/fake/one.md");
    std::fs::rename(&fake, fake.with_extension("new")).unwrap();
    reopen(&["/exclude 2 @fake"]);
    assert!(copy_of_other(&checkout).contains("SECRET-ONE"));
    assert!(!fake.with_extension("new").exists());
    assert!(
        !std::fs::read_to_string(&fake)
            .unwrap()
            .contains("SECRET-ONE")
    );
    reopen(&["/exclude 2"]);
    assert!(!copy.exists());
    // A crash can leave either file behind after the exclusion was recorded.
    std::fs::write(&copy, "SECRET-ONE").unwrap();
    std::fs::write(copy.with_extension("new"), "SECRET-ONE").unwrap();
    reopen(&[]);
    assert!(!copy.exists());
    assert!(!copy.with_extension("new").exists());
}

#[test]
fn repeating_a_completion_must_rework_the_original_target_of_a_link() {
    let checkout = Checkout::new();
    checkout.write("a.txt", "old\n");
    checkout.write("b.txt", "old\n");
    let link = checkout.work().join("alias.txt");
    std::os::unix::fs::symlink("a.txt", &link).unwrap();
    let update = |path| {
        vec![
            edit(path, Some("old\n"), "new\n"),
            chunk("Done: update file"),
        ]
    };
    let mut lines = in_turn(&["revise", "/undo", "yes"]);
    lines.pop();
    lines.push(then("> ", move || {
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("b.txt", &link).unwrap();
        vec![line("change the other file")]
    }));
    lines.extend(in_turn(&["/note", "finish the original", "/note"]));
    let came = between(
        &checkout,
        vec![update("alias.txt"), update("alias.txt"), update("a.txt")],
        vec![],
        lines,
    );
    let notes: Vec<_> = came
        .hints
        .lines()
        .filter(|line| line.contains("1. update file"))
        .collect();
    let [other, original] = notes.as_slice() else {
        panic!("{}", came.hints)
    };
    assert!(
        other.contains("file changes undone, check the work"),
        "{other}"
    );
    assert!(
        original.contains("done by") && !original.contains("undone"),
        "{original}"
    );
}

#[test]
fn a_new_completion_of_an_old_task_is_listed_with_the_edit_it_cites() {
    let checkout = Checkout::new();
    let tasks = (1..=11)
        .map(|n| format!("- [ ] task {n}\n"))
        .collect::<String>();
    let mut lines = vec!["plan"];
    lines.extend((2..=11).map(|n| made(format!("/note {n} done"))));
    lines.extend(["/note done: task 1 (#2)", "/note", "/other check", "yes"]);
    let came = between(
        &checkout,
        vec![vec![edit("plan.txt", None, "work\n"), chunk(&tasks)]],
        vec![vec![chunk("ok")]],
        in_turn(&lines),
    );
    assert!(
        came.hints.contains("1 note before these, see /note all"),
        "{}",
        came.hints
    );
    let latest = "task 1 [done by #2, 1 file changed]";
    let oldest = "task 2 [marked done in #3]";
    let sent = &came.other[0][0];
    assert!(sent.contains(latest) && !sent.contains(oldest), "{sent}");
    let copy = copy_of_other(&checkout);
    assert!(copy.contains(latest) && copy.contains(oldest), "{copy}");
    let came = between(
        &checkout,
        vec![],
        vec![],
        in_turn(&["/note all", "/thread 2"]),
    );
    let shown = &came.hints;
    assert_eq!(shown.matches("[marked done in #").count(), 10, "{shown}");
    assert!(
        shown.contains("1. task 1 (#2, 1 file changed)")
            && shown.contains("[done by #2, 1 file changed]"),
        "{shown}"
    );
    assert!(shown.contains("#2 changed 1 file: plan.txt"), "{shown}");
}

#[test]
fn redoing_confirmed_work_links_the_new_change_and_keeps_the_original_source() {
    let checkout = Checkout::new();
    let report = "Done 1: added file\nDone: wrote code";
    let work = || vec![edit("a.rs", None, "one\n"), chunk(report)];
    let came = between(
        &checkout,
        vec![
            work(),
            vec![edit("other.rs", None, "two\n"), chunk(report)],
            work(),
        ],
        vec![vec![chunk("ok")]],
        in_turn(&[
            "/note task: add a.rs",
            "start",
            "/note 1 done",
            "/undo",
            "yes",
            "edit a different file and repeat status",
            "/note",
            "do it again",
            "/note",
            "/other check",
            "yes",
        ]),
    );
    let warning = "file changes undone, check the work";
    assert_eq!(came.hints.matches(warning).count(), 2, "{}", came.hints);
    for text in [&came.other[0][0], &copy_of_other(&checkout)] {
        for line in [
            "1 (#1): add a.rs [done by #9, 1 file changed]",
            "2, said by Fake (#3, 1 file changed): wrote code [done by #9, 1 file changed]",
        ] {
            assert!(text.contains(line), "{line}\n{text}");
        }
        assert!(!text.contains(warning), "{text}");
    }
    let came = between(&checkout, vec![], vec![], in_turn(&["/note", "/thread 9"]));
    assert_eq!(
        came.hints.matches("[done by #9, 1 file changed]").count(),
        2,
        "{}",
        came.hints
    );
    assert!(
        came.hints.contains("#9 changed 1 file: a.rs"),
        "{}",
        came.hints
    );
}

#[test]
fn a_visible_source_does_not_reveal_an_excluded_decision() {
    let checkout = Checkout::new();
    let came = between(
        &checkout,
        vec![vec![chunk("ok")]],
        vec![vec![chunk("ok")]],
        in_turn(&[
            "use tabs",
            "/note decision: SECRET-ONE (#1)",
            "/pin 1",
            "/note 1: SECRET-TWO",
            "/exclude 3,5 @other",
            "/other check",
            "yes",
        ]),
    );
    for text in [&came.other[0][0], &copy_of_other(&checkout)] {
        assert!(text.contains("> use tabs\n"), "{text}");
        assert!(free(text) && !text.contains("decision 1"), "{text}");
    }
}

#[test]
fn emphasis_on_the_label_preserves_the_emphasis_inside_the_decision() {
    let checkout = Checkout::new();
    let came = between(
        &checkout,
        vec![vec![chunk("ok")]],
        vec![vec![chunk("ok")]],
        in_turn(&[
            "/note decision: use two spaces",
            "/note 1: use four spaces",
            "**Decision**: use **two spaces**",
            "/pin **Decision**: use **two spaces**",
            "/other check",
            "yes",
        ]),
    );
    assert!(came.fake[0][0].contains("says decision 1 again"));
    for text in [&came.other[0][0], &copy_of_other(&checkout)] {
        let current = part(text, "Decisions:\n", "Pinned:\n");
        assert!(
            current.contains("use four spaces") && current.matches("- ").count() == 1,
            "{text}"
        );
        assert!(text.contains("**Decision**: use **two spaces**\n  (⚠ It says decision 1 again, which no longer stands: 2 took its place.)"), "{text}");
    }
}
