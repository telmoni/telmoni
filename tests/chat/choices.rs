//! The answers to a question are one list: what one who follows a chat by its
//! events is told there is to pick from is what a person is shown, by the
//! same numbers, and an answer picks the same of both.

use telmoni::acp::event::Permission;

use super::*;

/// The questions of a chat, as one has them who follows it by its events
/// alone: a second screen, or an editor.
#[derive(Default)]
struct Questions {
    /// What is asked and waits for an answer, each as it was last told.
    open: Vec<Permission>,
    /// Each as it was told, every time it was.
    told: Vec<Permission>,
    /// Each as it was when it ended, with the number its answer has there.
    ended: Vec<(Permission, Option<usize>)>,
}

/// The names of the answers that `request` has, in their order.
fn names(request: &Permission) -> Vec<String> {
    let options = request.options.iter();
    options.map(|option| option.name.clone()).collect()
}

impl Questions {
    fn follow(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::PermissionRequest(request) => {
                self.told.push(request.clone());
                match self.open.iter_mut().find(|open| open.id == request.id) {
                    Some(open) => *open = request.clone(),
                    None => self.open.push(request.clone()),
                }
            }
            AgentEvent::PermissionEnded(ended) => {
                let at = self.open.iter().position(|open| open.id == ended.id);
                let asked = self.open.remove(at.expect("only what was asked ends"));
                let picked = match &ended.how {
                    Ending::Answered(option) => {
                        let at = asked.options.iter().position(|one| one == option);
                        Some(at.expect("an answer is one of those told") + 1)
                    }
                    _ => None,
                };
                self.ended.push((asked, picked));
            }
            _ => {}
        }
    }

    /// The answers each had when it ended, and the number of the one picked.
    fn ended(&self) -> Vec<(Vec<String>, Option<usize>)> {
        let ended = self.ended.iter();
        ended
            .map(|(asked, picked)| (names(asked), *picked))
            .collect()
    }

    /// The answers each had, every time it was told.
    fn told(&self) -> Vec<Vec<String>> {
        self.told.iter().map(names).collect()
    }

    /// Which was told, each time, by its id.
    fn ids(&self) -> Vec<&str> {
        let told = self.told.iter();
        told.map(|asked| asked.id.as_str().unwrap()).collect()
    }
}

/// What `asked` can destroy, and the folder of the chat's it would do that
/// in, as one is told who follows the chat.
fn can(asked: &Permission) -> Option<(&str, &str)> {
    let danger = asked.danger.as_ref()?;
    let (_, sub) = danger.folder.rsplit_once('/')?;
    Some((danger.can, sub))
}

/// What is `drawn` under a question about what `asked` can destroy: nothing,
/// where that is not known to. All of it is of what whoever follows is told.
fn warned(asked: &Permission) -> Option<String> {
    let danger = asked.danger.as_ref()?;
    let (can, folder) = (danger.can, &danger.folder);
    Some(format!("(⚠ this can {can}. Fake would do it in {folder}: "))
}

/// The answers under each question that was `drawn`, by their numbers: the
/// first is 1, and none is left out.
fn numbered(drawn: &str) -> Vec<Vec<String>> {
    let mut questions: Vec<Vec<String>> = Vec::new();
    for line in drawn.lines() {
        // Where the terminal takes colour, the chat's own lines are bold.
        let line = line.replace("\u{1b}[1m", "").replace("\u{1b}[22m", "");
        if line.starts_with("? ") {
            questions.push(Vec::new());
        } else if let Some((number, name)) = line.trim_start().split_once(") ")
            && line.starts_with("  ")
            && let Ok(number) = number.parse::<usize>()
            && let Some(answers) = questions.last_mut()
        {
            assert_eq!(number, answers.len() + 1, "{drawn}");
            answers.push(name.to_owned());
        }
    }
    questions
}

/// The answers an agent offers to what it asks, the one that allows it from
/// now on first: the last is called `last`, by which a test knows the question.
fn four(last: &str) -> serde_json::Value {
    json!([
        { "optionId": "always", "name": "Always allow", "kind": "allow_always" },
        { "optionId": "once", "name": "Allow", "kind": "allow_once" },
        { "optionId": "no", "name": "Reject", "kind": "reject_once" },
        { "optionId": "never", "name": last, "kind": "reject_always" },
    ])
}

/// The request `id` to allow `call`, with `options` to pick from, in either
/// version.
fn asks_with(v2: bool, id: &str, call: serde_json::Value, options: serde_json::Value) -> Step {
    let Step::Send(mut ask) = asks_in(v2, id, call) else {
        unreachable!()
    };
    ask["params"]["options"] = options;
    Step::Send(ask)
}

/// The call `id` that runs `command` in the folder `sub` of the chat's.
fn runs(id: &str, command: &str, sub: &str) -> serde_json::Value {
    json!({ "toolCallId": id, "title": "Terminal", "kind": "execute",
        "rawInput": { "command": command, "cwd": sub } })
}

/// A turn in which five things are asked, one after the other, and what is
/// typed once each is shown: by a number, or by the yes that what can destroy
/// work takes.
fn five(v2: bool) -> (Vec<Step>, Vec<(&'static str, Vec<Event>)>) {
    let mut steps = begun(v2);
    let broken = json!([
        { "name": "Broken", "kind": "allow_once" },
        { "optionId": "later", "name": "Later", "kind": "_defer" },
        { "optionId": "always", "name": "Always allow", "kind": "allow_always" },
        { "optionId": "no", "name": "No five", "kind": "reject_once" },
    ]);
    let two = json!([
        { "optionId": "always", "name": "Always allow", "kind": "allow_always" },
        { "optionId": "no", "name": "Reject four", "kind": "reject_once" },
    ]);
    steps.extend([
        asks_with(v2, "p1", runs("t1", "rm -rf out", "one"), four("Never one")),
        answered("p1", "selected", Some("no")),
        asks_with(v2, "p2", runs("t2", "rm -rf out", "two"), four("Never two")),
        answered("p2", "selected", Some("once")),
        asks_with(v2, "p3", runs("t3", "make", "three"), four("Never three")),
        answered("p3", "selected", Some("always")),
        asks_with(v2, "p4", runs("t4", "git push --force", "four"), two),
        answered("p4", "selected", Some("always")),
        asks_with(v2, "p5", runs("t5", "rm x", "five"), broken),
        answered("p5", "selected", Some("no")),
        over(v2, 3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    let cues = vec![
        ("Never one", vec![line("2")]),
        ("Never two", vec![line("yes")]),
        ("Never three", vec![line("1")]),
        ("Reject four", vec![line("yes")]),
        ("No five", vec![line("3"), Event::InputClosed]),
    ];
    (steps, cues)
}

/// The answers each of the [`five`] has, and the number of the one picked.
fn of_the_five() -> Vec<(Vec<String>, Option<usize>)> {
    let asked = |names: &[&str], picked: usize| {
        let names = names.iter().map(|name| (*name).to_owned());
        (names.collect(), Some(picked))
    };
    vec![
        asked(&["Allow", "Reject", "Never one"], 2),
        asked(&["Allow", "Reject", "Never two"], 1),
        asked(&["Always allow", "Allow", "Reject", "Never three"], 1),
        asked(&["Always allow", "Reject four"], 1),
        asked(&["Later", "Always allow", "No five"], 3),
    ]
}

/// Holds a chat with a stand-in playing `steps`, at `terminal` or with none,
/// each of `cues` typed once its text is drawn where the questions are: what
/// was drawn there, and what one who follows it by its events has of them.
/// `told` is told of each event as well, with the way to the chat.
fn followed(
    steps: Vec<Step>,
    cues: Vec<(&'static str, Vec<Event>)>,
    terminal: Option<Terminal<'_>>,
    told: &mut dyn FnMut(&Source, &AgentEvent, &Sender<Event>),
) -> (String, Questions) {
    let among = Among {
        seconds: Vec::new(),
        others: &Vec::new,
        recorded: false,
    };
    let mut has = Questions::default();
    let (cues, beside) = match terminal {
        Some(_) => (Vec::new(), Some(cues)),
        None => (cues, None),
    };
    let at_terminal = beside.is_some();
    let (held, drawn, hints, _) = chat_reporting(
        steps,
        among,
        vec![line("go")],
        cues,
        beside,
        terminal,
        &mut |source, event, chat| {
            has.follow(event);
            told(source, event, chat);
        },
    );
    held.unwrap();
    assert!(has.open.is_empty(), "{drawn}{hints}");
    (if at_terminal { hints } else { drawn }, has)
}

// ⚠ The list its agent offers is not always the one a person picks from: of
// what can destroy work no answer allows it from now on, where one allows it
// once. One who follows the chat is told the list that is shown, so that a
// number means the same answer to both.
#[test]
fn one_who_follows_a_chat_is_told_the_answers_a_person_is_shown() {
    for v2 in [false, true] {
        let (steps, cues) = five(v2);
        let (drawn, has) = followed(steps, cues, None, &mut |_, _, _| {});
        // Each was told once, and drawn once, with the same answers.
        assert_eq!(has.ids(), ["p1", "p2", "p3", "p4", "p5"]);
        assert_eq!(has.told(), numbered(&drawn), "{drawn}");
        // The number typed is that of the answer among those told.
        assert_eq!(has.ended(), of_the_five(), "{drawn}");
        // What each can destroy, and where, is told as it is drawn.
        let cans: Vec<_> = has.told.iter().map(can).collect();
        let (files, work) = ("delete files", "throw away changes or commits");
        assert_eq!(
            cans,
            [
                Some((files, "one")),
                Some((files, "two")),
                None,
                Some((work, "four")),
                Some((files, "five")),
            ]
        );
        let warned: Vec<String> = has.told.iter().filter_map(warned).collect();
        assert_eq!(warned.len(), 4);
        for warned in &warned {
            assert_eq!(
                drawn.matches(warned.as_str()).count(),
                1,
                "{warned}\n{drawn}"
            );
        }
        assert_eq!(drawn.matches("(⚠ this can ").count(), 4, "{drawn}");
        // A line picks the same answer for one who has the events alone, and
        // each answer told of can be given by its number.
        let typed = ["2", "yes", "1", "yes", "3"];
        for ((asked, picked), line) in has.ended.iter().zip(typed) {
            let picked = &asked.options[picked.unwrap() - 1];
            assert_eq!(asked.chosen(line), Some(picked), "{line}");
            for (number, option) in (1..).zip(&asked.options) {
                let line = asked.answer(number).unwrap();
                assert_eq!(asked.chosen(&line), Some(option), "{line}");
            }
        }
    }
}

/// `told`, a chat's events a line each, without what tells its folder from
/// that of another chat.
fn anywhere(told: &[String]) -> Vec<String> {
    let one = |told: &String| {
        let mut parts = told.split("telmoni-chat-");
        let mut all = parts.next().unwrap().to_owned();
        for part in parts {
            let rest = part.trim_start_matches(|c: char| c.is_ascii_digit() || c == '-');
            all = format!("{all}telmoni-chat{rest}");
        }
        all
    };
    told.iter().map(one).collect()
}

// What is told of a chat is no matter of how it is drawn: with no terminal,
// at one that only has the questions, and at a narrow one in colour that has
// the whole chat, the same events come, and each shows the answers by the
// numbers that whoever follows has.
#[test]
fn what_is_told_of_a_chat_is_the_same_however_it_is_drawn() {
    for v2 in [false, true] {
        let mut all = Vec::new();
        for drawn_as in 0..3 {
            let terminal = |columns: &'static dyn Fn() -> usize, whole: bool| Terminal {
                names: None,
                settle: Duration::ZERO,
                columns,
                colour: whole,
                whole,
            };
            let terminal = match drawn_as {
                0 => None,
                1 => Some(terminal(&|| WIDE, false)),
                _ => Some(terminal(&|| 40, true)),
            };
            let (steps, cues) = five(v2);
            let mut told = Vec::new();
            let (drawn, has) = followed(steps, cues, terminal, &mut |source, event, _| {
                told.push(support::told::told(source, event));
            });
            assert_eq!(has.told(), numbered(&drawn), "{drawn}");
            assert_eq!(has.ended(), of_the_five(), "{drawn}");
            all.push(anywhere(&told));
        }
        assert_eq!(all[0].len(), 5 + 5 + 1, "{all:#?}");
        assert_eq!(all[0], all[1]);
        assert_eq!(all[0], all[2]);
    }
}

// What an agent says of a call while it asks about it can make another
// question of that: both are shown it again, with the answers it has then.
#[test]
fn a_question_that_changes_is_told_again_with_the_answers_it_has_then() {
    for v2 in [false, true] {
        let mut steps = begun(v2);
        steps.extend([
            asks_with(v2, "p1", runs("t1", "make", "one"), four("Never")),
            answered("p1", "selected", Some("once")),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let other = json!({ "rawInput": { "command": "rm -rf out", "cwd": "one" } });
        let cues = vec![
            (
                "4) Never\n",
                vec![said(0, tells_call(v2, false, "t1", other))],
            ),
            // No number allows what can destroy work.
            ("only this once)\n", vec![line("1")]),
            ("no refuses it)\n", vec![line("yes"), Event::InputClosed]),
        ];
        let (drawn, has) = followed(steps, cues, None, &mut |_, _, _| {});
        let all = ["Always allow", "Allow", "Reject", "Never"].map(str::to_owned);
        let fewer = all[1..].to_vec();
        assert_eq!(has.told(), [all.to_vec(), fewer.clone()], "{drawn}");
        assert_eq!(has.told(), numbered(&drawn), "{drawn}");
        assert_eq!(has.ended(), [(fewer, Some(1))], "{drawn}");
        assert_eq!(drawn.matches("changed what it asks").count(), 1, "{drawn}");
        let cans: Vec<_> = has.told.iter().map(can).collect();
        assert_eq!(cans, [None, Some(("delete files", "one"))]);
        let warned = warned(&has.told[1]).unwrap();
        assert_eq!(drawn.matches(&warned).count(), 1, "{drawn}");
        // The number that picked the second answer picks nothing by now, to
        // one who follows as to the chat.
        let (first, then) = (&has.told[0], &has.told[1]);
        assert_eq!(first.chosen("1").map(|one| one.id.as_str()), Some("always"));
        assert_eq!(then.chosen("1"), None);
        assert_eq!(then.chosen("yes").map(|one| one.id.as_str()), Some("once"));
    }
}

// A question that waits behind another is told when it comes, and shown
// later: what it can destroy is known by what is there when it is shown. Where
// that is another by then, one who follows the chat is told so before any
// answer can be given.
#[test]
fn what_a_question_is_by_the_time_it_is_shown_is_told_before_it_is_answered() {
    for v2 in [false, true] {
        let own = scratch();
        let (made, new) = (own.join("made.txt"), own.join("new.txt"));
        let write = if v2 {
            json!({ "type": "diff", "changes": [{ "path": new, "operation": "add" }] })
        } else {
            json!({ "type": "diff", "path": new, "oldText": null, "newText": "x\n" })
        };
        let write = json!({ "toolCallId": "t2", "title": "Write", "kind": "edit",
            "content": [write] });
        let checkout = format!("git checkout {}", made.display());
        let mut steps = begun(v2);
        steps.extend([
            asks_with(v2, "p1", runs("t1", "make", "one"), four("Never one")),
            asks_with(v2, "p2", write, four("Never two")),
            asks_with(
                v2,
                "p3",
                runs("t3", &checkout, "three"),
                four("Never three"),
            ),
            answered("p1", "selected", Some("always")),
            answered("p2", "selected", Some("no")),
            answered("p3", "selected", Some("once")),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let cues = vec![
            ("Never two", vec![line("3")]),
            ("Never three", vec![line("yes"), Event::InputClosed]),
        ];
        let mut first = true;
        let (drawn, has) = followed(steps, cues, None, &mut |_, event, chat| {
            // All three wait, and the first is shown: only now is there what
            // the other two are about.
            let last = matches!(event, AgentEvent::PermissionRequest(asked) if asked.id == "p3");
            if last && std::mem::take(&mut first) {
                std::fs::write(&made, "made\n").unwrap();
                std::fs::write(&new, "kept\n").unwrap();
                chat.send(line("1")).unwrap();
            }
        });
        let _ = std::fs::remove_dir_all(&own);
        let all = |last: &str| ["Always allow", "Allow", "Reject", last].map(str::to_owned);
        let ended = has.ended();
        assert_eq!(
            ended,
            [
                (all("Never one").to_vec(), Some(1)),
                (all("Never two").to_vec(), Some(3)),
                (all("Never three")[1..].to_vec(), Some(1)),
            ],
            "{drawn}"
        );
        // Each as it was shown is as it was last told.
        let shown: Vec<_> = ended.into_iter().map(|(names, _)| names).collect();
        assert_eq!(shown, numbered(&drawn), "{drawn}");
        // The two that waited were told again as they came to be shown: by
        // then one replaces a file, and the other can throw work away.
        assert_eq!(has.ids(), ["p1", "p2", "p3", "p2", "p3"]);
        let new = new.to_str().unwrap().to_owned();
        let replaces: Vec<_> = has.told.iter().map(|asked| &asked.replaces[..]).collect();
        let none: &[String] = &[];
        assert_eq!(
            replaces,
            [none, none, none, std::slice::from_ref(&new), none]
        );
        let cans: Vec<_> = has.told.iter().map(can).collect();
        let work = Some(("throw away changes or commits", "three"));
        assert_eq!(cans, [None, None, None, None, work]);
        let replaced = format!("  ({new} is there already: this replaces all it holds)\n");
        assert_eq!(drawn.matches(&replaced).count(), 1, "{drawn}");
        let warned = warned(&has.told[4]).unwrap();
        assert_eq!(drawn.matches(&warned).count(), 1, "{drawn}");
    }
}

// A screen can choose the second question first. Nothing else can take
// that answer, even with the same request id and revision.
#[test]
fn a_screen_answers_only_the_request_it_read() {
    for v2 in [false, true] {
        let mut steps = begun(v2);
        steps.extend([
            asks_in(v2, "first", runs("t1", "make", "one")),
            asks_in(v2, "second", runs("t2", "rm -rf out", "two")),
            answered("second", "selected", Some("once")),
            answered("first", "selected", Some("no")),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let mut first = None;
        let mut ends = Vec::new();
        let (held, drawn, _, _) = chat_reporting(
            steps,
            Among {
                seconds: vec![],
                others: &Vec::new,
                recorded: false,
            },
            vec![line("go")],
            vec![],
            None,
            None,
            &mut |source, event, send| match event {
                AgentEvent::PermissionRequest(p) if p.id == "first" => first = Some(p.clone()),
                AgentEvent::PermissionRequest(p) => {
                    for field in 0..4 {
                        let mut other = source.clone();
                        match field {
                            0 => other.agent = "another".into(),
                            1 => other.thread = "another".into(),
                            2 => other.session = "another".into(),
                            _ => other.turn = None,
                        }
                        send.send(p.reply(&other, "no".into())).unwrap();
                    }
                    for text in ["1", "y", "yes", "no"] {
                        send.send(p.reply(source, text.into())).unwrap();
                    }
                    send.send(first.as_ref().unwrap().reply(source, "no".into()))
                        .unwrap();
                    send.send(Event::InputClosed).unwrap();
                }
                AgentEvent::PermissionEnded(p) => ends.push(p.id.clone()),
                _ => {}
            },
        );
        held.unwrap();
        assert_eq!(ends, [json!("second"), json!("first")], "{drawn}");
        assert_eq!(drawn.matches("answer ignored").count(), 5, "{drawn}");
        assert_eq!(drawn.matches("no refuses it").count(), 2, "{drawn}");
    }
}

#[test]
fn an_old_answer_cannot_follow_a_changed_or_withdrawn_request() {
    for v2 in [false, true] {
        let mut steps = begun(v2);
        steps.extend([
            asks_in(v2, "lost", runs("t1", "make", "one")),
            takes_back("lost"),
            answered("lost", "cancelled", None),
            asks_in(v2, "again", runs("t2", "make", "two")),
            tells_call(
                v2,
                false,
                "t2",
                json!({"rawInput":{"command":"rm -rf out"}}),
            ),
            answered("again", "selected", Some("no")),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let mut old = Vec::new();
        let (held, drawn, _, _) = chat_reporting(
            steps,
            Among {
                seconds: vec![],
                others: &Vec::new,
                recorded: false,
            },
            vec![line("go")],
            vec![],
            None,
            None,
            &mut |source, event, send| {
                if let AgentEvent::PermissionRequest(p) = event {
                    if old.len() < 2 {
                        old.push(p.reply(source, "yes".into()));
                    } else {
                        for answer in old.drain(..) {
                            send.send(answer).unwrap();
                        }
                        send.send(p.reply(source, "no".into())).unwrap();
                        send.send(Event::InputClosed).unwrap();
                    }
                }
            },
        );
        held.unwrap();
        assert_eq!(drawn.matches("answer ignored").count(), 2, "{drawn}");
    }
}

#[test]
fn an_ambiguous_request_id_is_refused_and_a_later_reuse_needs_a_new_answer() {
    for v2 in [false, true] {
        let mut steps = begun(v2);
        steps.extend([
            asks_in(v2, "p", runs("a", "make", "one")),
            asks_in(v2, "p", runs("b", "make clean", "two")),
            answered("p", "cancelled", None),
            answered("p", "cancelled", None),
            asks_in(v2, "p", runs("c", "make check", "three")),
            answered("p", "selected", Some("no")),
            over(v2, 3, "end_turn"),
            Step::UntilInputCloses,
        ]);
        let mut old = None;
        let mut ended = Vec::new();
        let (held, drawn, _, _) = chat_reporting(
            steps,
            Among {
                seconds: vec![],
                others: &Vec::new,
                recorded: false,
            },
            vec![line("go")],
            vec![],
            None,
            None,
            &mut |source, event, send| match event {
                AgentEvent::PermissionRequest(p) => {
                    if let Some(old) = old.take() {
                        send.send(old).unwrap();
                        send.send(p.reply(source, "no".into())).unwrap();
                        send.send(Event::InputClosed).unwrap();
                    } else {
                        old = Some(p.reply(source, "yes".into()));
                    }
                }
                AgentEvent::PermissionEnded(p) => ended.push(p.how.clone()),
                _ => {}
            },
        );
        held.unwrap();
        assert!(
            matches!(&ended[..], [Ending::Cancelled, Ending::Answered(o)] if o.id == "no"),
            "{drawn}"
        );
        assert!(drawn.contains("answer ignored"), "{drawn}");
    }
}
