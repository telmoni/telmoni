//! A v2 agent says that its session rests, never which message that is the end
//! of the work on. The turn of a message ends with the work on that one: what
//! its agent answers then is drawn, kept and told to the next agent, whatever
//! else the agent has going, and in whatever order it says so.

use super::background::told_by_now;
use super::notes::ends;
use super::*;

/// What became of the message "one", which Fake, a v2 agent, tells of in
/// `after`, its session being as `before` leaves it: the chat, and what Other
/// was sent to catch up as the next message went to that one.
fn asked_one(before: Vec<Step>, after: Vec<Step>) -> (Held, String) {
    let dir = scratch();
    let kept = dir.join("kept");
    let mut steps = opening_v2("Fake");
    steps.extend(before);
    steps.extend([says("a0", "ready\n"), prompt("one")]);
    steps.extend(after);
    steps.push(Step::UntilInputCloses);
    let other = keeping(&kept, opening_as("Other", serde_json::Value::Null), 1);
    let typed = vec![
        line("one"),
        line("/other = review it"),
        line("yes"),
        Event::InputClosed,
    ];
    let told = telling_among(
        steps,
        vec![("other-acp", "Other", other)],
        vec![],
        vec![("ready\n", typed)],
    );
    let sent = support::prompts(&kept);
    let caught_up = sent.first().and_then(|texts| texts.first());
    let caught_up = caught_up.cloned().unwrap_or_default();
    std::fs::remove_dir_all(dir).unwrap();
    (told, caught_up)
}

/// The answer "mine" is the one to the message "one": drawn, told as part of
/// its turn before that ends, kept, and what the next agent is told of.
fn is_mine((told, caught_up): &(Held, String), case: &str) {
    told.held.as_ref().unwrap();
    let all = || format!("{case}: {}\n{:#?}", told.drawn, told.events);
    assert!(told.drawn.contains("\nmine\n"), "{}", all());
    let at = |said: &str| told.events.iter().position(|line| line == said);
    let mine = at(r#"fake s1 1: text a1 + ["mine"]"#);
    let ends = at("fake s1 1: end end_turn");
    assert!(mine.is_some() && mine < ends, "{}", all());
    let ended = told.events.iter().filter(|line| line.contains(" 1: end "));
    assert_eq!(ended.count(), 1, "{}", all());
    // Kept by its lines: one ends where a call came behind it.
    let answers = answers_of(&told.record, "text");
    let kept = answers.first().and_then(|kept| kept.as_str());
    assert_eq!(kept.map(str::trim_end), Some("mine"), "{}", all());
    let stopped = answers_of(&told.record, "stopped");
    assert_eq!(stopped.first(), Some(&json!("end_turn")), "{}", all());
    let told_on = "Fake answered, in full:\n> mine";
    assert!(caught_up.contains(told_on), "{case}: {caught_up}");
}

fn running() -> Step {
    state("running", None)
}

fn rests() -> Step {
    state_beside("idle", json!([]))
}

/// The answer to the message "one": its session has it, as `u1`.
fn takes() -> Step {
    taken(3, "u1")
}

/// Where the message "one" stands among all that is said.
fn stands() -> Step {
    update(
        "user_message",
        json!({ "messageId": "u1", "content": [{ "type": "text", "text": "one" }] }),
    )
}

fn mine() -> Step {
    says("a1", "mine")
}

/// A command that its agent has going beside its turns begins; the session
/// rests with that going on; and it is over.
fn watches() -> Step {
    let watch = json!({ "title": "Watch", "kind": "execute", "status": "in_progress",
        "rawInput": { "command": "make watch" } });
    tells_call(true, true, "b1", watch)
}

fn rests_beside() -> Step {
    state_beside("idle", json!([{ "type": "tool_call", "toolCallId": "b1" }]))
}

fn watch_ends() -> Step {
    tells_call(true, false, "b1", json!({ "status": "completed" }))
}

/// Longer than an agent has to begin again once it has said something.
fn a_while() -> Step {
    shell("/bin/sleep 1.4")
}

// ⚠ Work that an agent begins by itself, as a message is on its way to it, is
// not the work on that message, though it takes the message meanwhile: what
// it tells of that work is no word that it has begun on the message, and its
// rest ends no turn while the agent may yet begin.
#[test]
fn work_beside_a_v2_turn_that_begins_before_the_message_is_taken_ends_no_turn() {
    let after = vec![
        running(),
        watches(),
        takes(),
        rests_beside(),
        a_while(),
        running(),
        mine(),
        watch_ends(),
        rests(),
    ];
    is_mine(&asked_one(vec![], after), "begun before it was taken");
}

// ⚠ A call that an agent tells of once it has the message can be of work it
// has going beside its turns. That is no answer: a session that rests with
// nothing said has not answered, whether it went to work before it took the
// message or after.
#[test]
fn a_call_of_work_beside_a_v2_turn_is_no_answer_to_its_message() {
    for (case, first) in [
        ("at work once it had the message", [takes(), running()]),
        ("at work before it had the message", [running(), takes()]),
    ] {
        let mut after = Vec::from(first);
        after.extend([
            watches(),
            rests_beside(),
            running(),
            mine(),
            watch_ends(),
            rests(),
        ]);
        is_mine(&asked_one(vec![], after), case);
    }
}

// ⚠ What an agent that its agent started says is no answer of its agent's:
// the session that rests behind it has yet to answer.
#[test]
fn what_an_agent_it_started_says_is_no_answer_of_a_v2_agents() {
    let helper =
        |state: serde_json::Value| started("s2", json!({ "title": "Helper", "state": state }));
    for (case, first) in [
        ("at work once it had the message", [takes(), running()]),
        ("at work before it had the message", [running(), takes()]),
    ] {
        let mut after = Vec::from(first);
        after.extend([
            helper(json!({ "state": "running" })),
            within("s2", state("running", None)),
            within("s2", says("c1", "helping")),
            state_beside("idle", json!([{ "type": "subagent", "sessionId": "s2" }])),
            running(),
            within("s2", state("idle", Some("end_turn"))),
            mine(),
            rests(),
        ]);
        let told = asked_one(vec![], after);
        is_mine(&told, case);
        // What that one said is told as its own, and is in nobody's answer.
        let helping = r#"fake s2 1: text c1 + ["helping"]"#;
        assert!(told.0.events.iter().any(|line| line == helping), "{case}");
        assert!(!told.0.record.contains("helping"), "{case}");
    }
}

// ⚠ A message stands in the conversation where its agent first tells of it.
// Work that ended before that was on something else, however long the agent
// then takes to begin: no time that passes ends the turn.
#[test]
fn a_v2_session_that_rests_before_its_message_stands_has_not_answered_it() {
    let idle = || state("idle", Some("end_turn"));
    // Longer than an agent that has said nothing has to begin.
    let long = || shell("/bin/sleep 5.6");
    for (case, after) in [
        (
            "told where it stands, then taken",
            vec![
                idle(),
                stands(),
                takes(),
                long(),
                running(),
                mine(),
                rests(),
            ],
        ),
        (
            "taken, then told where it stands",
            vec![
                idle(),
                takes(),
                stands(),
                long(),
                running(),
                mine(),
                rests(),
            ],
        ),
    ] {
        is_mine(&asked_one(vec![running()], after), case);
    }
}

// ⚠ The answer that a session has the message can come behind anything: the
// rest of work that told of nothing but a call beside its turns is not made
// the end of the turn by it.
#[test]
fn a_v2_answer_that_comes_behind_the_rest_of_other_work_ends_no_turn() {
    let after = vec![
        stands(),
        running(),
        watches(),
        rests_beside(),
        takes(),
        running(),
        mine(),
        watch_ends(),
        rests(),
    ];
    is_mine(&asked_one(vec![], after), "its answer behind the rest");
}

// ⚠ An agent can say more once its turn is over: an answer that came too late
// to be part of the turn, or word of work it has going. It was drawn, so it
// is kept too, once, as what its agent said after the turn, and the next
// agent is told of it. The answer of the turn itself is as it was.
#[test]
fn what_an_agent_says_once_its_turn_is_over_is_kept_and_told_to_the_next() {
    for v2 in [false, true] {
        let dir = scratch();
        let kept = dir.join("kept");
        let mut steps = begun(v2);
        steps.extend([says("a1", "On it.\n"), over(v2, 3, "end_turn")]);
        steps.extend([
            shell("/bin/sleep 0.8"),
            says(
                "a2",
                "Open question: which units?\n- [ ] document them\nThe answer is 42.\n",
            ),
            Step::UntilInputCloses,
        ]);
        let other = keeping(&kept, opening_as("Other", serde_json::Value::Null), 1);
        let next = vec![line("/other = review it"), line("yes"), Event::InputClosed];
        let told = telling_among(
            steps,
            vec![("other-acp", "Other", other)],
            vec![line("go")],
            vec![("The answer is 42.\n", next)],
        );
        let sent = support::prompts(&kept);
        let caught_up = sent.first().and_then(|texts| texts.first());
        let caught_up = caught_up.cloned().unwrap_or_default();
        std::fs::remove_dir_all(dir).unwrap();
        let all = || format!("v2 {v2}: {}\n{caught_up}\n{}", told.drawn, told.record);
        told.held.as_ref().unwrap_or_else(|_| panic!("{}", all()));
        let late = "said this after its turn had ended:";
        assert_eq!(caught_up.matches(late).count(), 1, "{}", all());
        for note in [
            "Open questions:\n- 1, said by Fake (#3): which units?",
            "To do:\n- 2, said by Fake (#3): document them",
        ] {
            assert!(caught_up.contains(note), "{note}\n{}", all());
        }
        assert_eq!(
            caught_up.matches("The answer is 42.").count(),
            1,
            "{}",
            all()
        );
        let rows = lines_of_record(&told.record);
        let says_it = |row: &&serde_json::Value| {
            let told = row["told"].as_str();
            told.is_some_and(|told| told.contains(late) && told.contains("The answer is 42."))
        };
        assert_eq!(rows.iter().filter(says_it).count(), 1, "{}", all());
        let answers = answers_of(&told.record, "text");
        // Fake's own, before the one of Other.
        let answer = answers.first().and_then(|answer| answer.as_str());
        let answer = answer.unwrap_or_default();
        assert!(
            answer.contains("On it.") && !answer.contains("42"),
            "{}",
            all()
        );
    }
}

// ⚠ It can come between two turns of another agent, the chat having gone back to
// the one that says it for no message: the other goes on as the last that had a
// turn, and is shown to be told that before it is.
#[test]
fn what_an_agent_says_between_the_turns_of_another_is_shown_before_that_is_told_it() {
    let checkout = Checkout::new();
    let [now, said, to] = ["now", "said", "to-other"].map(|name| checkout.0.join(name));
    let mut fake = begun(false);
    fake.extend([
        chunk("On it.\n"),
        done(3, "end_turn"),
        shell(&format!(
            "until [ -e '{}' ]; do /bin/sleep 0.05; done",
            now.display()
        )),
        chunk("The answer is 42.\n"),
        shell(&format!(": >'{}'", said.display())),
        Step::UntilInputCloses,
    ]);
    let other = keeping(&to, opening_as("Other", serde_json::Value::Null), 2);
    let (held, drawn, hints, _) = chat_in_among(
        &checkout,
        fake,
        vec![("other-acp", "Other", other)],
        vec![
            typing("> ", "go"),
            typing("> ", "/other review it"),
            typing("yes or no? ", "yes"),
            typing("> ", "/fake"),
            then("> ", || {
                std::fs::write(&now, "").unwrap();
                told_by_now(&said);
                vec![line("/note task: check the answer"), line("/other and now")]
            }),
            typing("yes or no? ", "yes"),
            ends(),
        ],
    );
    held.unwrap_or_else(|why| panic!("{why:#}: {drawn}\n{hints}"));
    let (_, asked) = hints
        .rsplit_once("Before your message, Other would be sent this to catch it up:\n")
        .unwrap();
    assert!(
        asked.contains("Fake said this after its turn had ended:")
            && asked.contains("The answer is 42.")
            && !asked.contains("On it."),
        "{hints}"
    );
    let sent = support::prompts(&to);
    let [_, last] = sent.as_slice() else {
        panic!("{hints}\n{sent:?}");
    };
    assert_eq!(last[1], "and now");
    assert!(last[0].contains("The answer is 42."), "{last:?}");
    assert!(
        last[0].contains("To do:\n- 1 (#5): check the answer"),
        "{last:?}"
    );
}
