//! Conversations that were recorded, held again. `recordings` has what passed
//! between a chat and an agent, a file for each: the agent says it again here,
//! the person types what they typed, and the chat is to send the same, to tell
//! of the same and to draw the same.
//!
//! See *Record a conversation* in ARCHITECTURE.md for how to make one.

#![cfg(unix)]

mod support;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::{Shared, Step, kept, plant_agent, quoted, watched};
use telmoni::acp::event::{AgentEvent, Permission, Source, Usage};
use telmoni::acp::{Incoming, Offered, Process, Protocol};
use telmoni::chat::{Event, Place, run_interactive, run_with_events};
use telmoni::tui::{Interactive, Key, Row};

const RECORDINGS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/recordings");

/// What a recording has for the folder the agent worked in.
const FOLDER: &str = "/project";

/// What a stand-in says for the person to do the next thing they did, which the
/// chat never gets.
const NEXT: &str = "_replay/next";

/// The same once the chat has taken all that was said before: the limit of a
/// plan by this name, which nothing draws. ⚠ The chat stops a turn at once,
/// whatever it is yet to take.
const TAKEN: &str = "replay";

/// A line that passed, from the chat or from its agent.
enum Passed {
    Sent(Value),
    /// As it came: it need not be a message.
    Said(String),
}

/// What the person did.
enum Did {
    Typed(String),
    /// Answered the request with this id, once they had read it, by picking
    /// the answer with that one.
    Answered(String, String),
    /// Stopped the turn, and with it the request with this id where one was
    /// yet to be answered.
    Interrupted(Option<String>),
    Left,
}

/// The person, who does each thing when an agent waits for what comes of it.
struct Person {
    display: Option<Arc<Interactive>>,
    sender: Sender<Event>,
    does: VecDeque<Did>,
    /// How many of those the agent has come to.
    due: usize,
    /// The requests that were drawn whole, by their ids.
    read: HashSet<String>,
    /// Each request as the chat last told of it, by its id: the answers there
    /// are to pick from, which need not be all that its agent offered.
    asked: HashMap<String, Permission>,
}

impl Person {
    /// The agent has come to what the person does next.
    fn next(&mut self) {
        self.due += 1;
        self.act();
    }

    /// Does what is due, up to what is about a question that is yet to be read.
    fn act(&mut self) {
        while self.due > 0 {
            let unread = |did: &mut Did| match did {
                Did::Answered(id, _) | Did::Interrupted(Some(id)) => !self.read.contains(id),
                _ => false,
            };
            if self.does.front_mut().is_none_or(unread) {
                return;
            }
            self.due -= 1;
            let event = match self.does.pop_front() {
                Some(Did::Typed(line)) => Event::Line(line),
                // ⚠ By its number among the answers the chat told of, as one
                // types who has only those.
                Some(Did::Answered(id, picked)) => {
                    let asked = &self.asked[&id];
                    let at = asked.options.iter().position(|one| one.id == picked);
                    let number = at.expect("the answer picked then is one to pick from now") + 1;
                    let line = asked.answer(number).unwrap();
                    if let Some(display) = &self.display {
                        let at = std::time::Instant::now();
                        for c in line.chars() {
                            display.key(Key::Text(c), at);
                        }
                        display
                            .key(Key::Enter, at)
                            .expect("the displayed choice can be answered")
                    } else {
                        Event::Line(line)
                    }
                }
                Some(Did::Interrupted(_)) => Event::Interrupt,
                Some(Did::Left) | None => Event::InputClosed,
            };
            let _ = self.sender.send(event);
        }
    }
}

/// What the chat draws, read by the person.
struct Drawn {
    text: Vec<u8>,
    person: Arc<Mutex<Person>>,
    /// The request that is being drawn: its id, how much was drawn before it,
    /// and the row of its last answer.
    asked: Option<(String, usize, String)>,
}

impl Drawn {
    /// The chat puts `request` to the person: it is drawn next.
    fn asks(&mut self, request: &Permission) {
        let last = request.options.last();
        let last = format!(") {}\n", last.map_or("", |option| &option.name));
        self.asked = Some((request.id.to_string(), self.text.len(), last));
    }
}

impl Write for Drawn {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.text.extend_from_slice(bytes);
        let whole = |(_, from, last): &mut (String, usize, String)| {
            String::from_utf8_lossy(&self.text[*from..]).contains(&*last)
        };
        if let Some((id, _, _)) = self.asked.take_if(whole) {
            let mut person = self.person.lock().unwrap();
            person.read.insert(id);
            person.act();
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What passed in the recording at `path`. A line that begins with `#` is
/// about it.
fn read(path: &Path) -> Vec<Passed> {
    let recording = fs::read_to_string(path).unwrap();
    let lines = recording.lines().filter(|line| !line.starts_with('#'));
    let passed = lines.map(|line| match line.split_once(' ') {
        Some((">", sent)) => Passed::Sent(serde_json::from_str(sent).unwrap()),
        Some(("<", said)) => Passed::Said(said.to_owned()),
        _ => panic!("{} has a line of neither side: {line}", path.display()),
    });
    passed.collect()
}

fn method(message: &Value) -> Option<&str> {
    message.get("method").and_then(Value::as_str)
}

/// The requests to allow something that are yet to be answered, by their ids,
/// in the order they came.
type Asked = Vec<String>;

/// What the person did for the chat to send `sent`, with what was `asked` by
/// then; none where that is the chat's own doing.
fn did(sent: &Value, asked: &mut Asked) -> Option<Did> {
    match method(sent) {
        Some("session/prompt") => {
            let [block] = &sent["params"]["prompt"].as_array().unwrap()[..] else {
                panic!("nobody types a message of several blocks: {sent}");
            };
            let text = block["text"].as_str().expect("a message of text");
            assert!(!text.contains('\n'), "nobody types this in a line: {sent}");
            Some(Did::Typed(text.to_owned()))
        }
        // The one shown is the one that has waited longest.
        Some("session/cancel") => Some(Did::Interrupted(asked.first().cloned())),
        Some("initialize" | "session/new") => None,
        Some(_) => panic!("a replay cannot tell what this comes of: {sent}"),
        None => {
            let id = sent["id"].to_string();
            let of = asked.iter().position(|asked| *asked == id)?;
            asked.remove(of);
            let picked = sent["result"]["outcome"]["optionId"].as_str()?;
            Some(Did::Answered(id, picked.to_owned()))
        }
    }
}

/// An agent that says in `dir` what `recording` has one say, each time after
/// it was sent as much as then, and what the person did, in order.
fn stand_in(recording: &[Passed], dir: &str, sent: &Path) -> (Vec<Step>, Vec<Did>) {
    let next = json!({ "jsonrpc": "2.0", "method": NEXT });
    let taken = |session: &str| {
        let limit = json!({ "_claude/rateLimit": { "rateLimitType": TAKEN } });
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session,
            "update": { "sessionUpdate": "usage_update", "_meta": limit } } })
    };
    let (mut steps, mut person) = (vec![Step::Keep(sent.to_owned())], Vec::new());
    // The chat numbers its requests from 1, whatever they were then.
    let (mut requests, mut asked) = (HashMap::new(), Asked::new());
    let of = |passed: &Passed| matches!(passed, Passed::Sent(_));
    for side in recording.chunk_by(|one, next| of(one) == of(next)) {
        // The person acts before the first of what came of that is waited for.
        let mut waits = Vec::new();
        for passed in side {
            match passed {
                Passed::Sent(message) => {
                    if let Some(did) = did(message, &mut asked) {
                        steps.push(Step::Send(match did {
                            Did::Interrupted(None) => {
                                taken(message["params"]["sessionId"].as_str().unwrap())
                            }
                            _ => next.clone(),
                        }));
                        person.push(did);
                    }
                    if method(message).is_some() && message.get("id").is_some() {
                        requests.insert(message["id"].to_string(), requests.len() + 1);
                    }
                    waits.push(Step::Expect(Vec::new()));
                }
                Passed::Said(line) => {
                    let mut line = line.replace(FOLDER, dir);
                    if let Ok(mut said) = serde_json::from_str::<Value>(&line) {
                        let id = said["id"].to_string();
                        if method(&said) == Some("session/request_permission") {
                            asked.push(id);
                        } else if method(&said).is_none()
                            && let Some(&number) = requests.get(&id)
                        {
                            said["id"] = json!(number);
                            line = said.to_string();
                        }
                    }
                    steps.push(Step::Shell(format!("printf '%s\\n' {}", quoted(&line))));
                }
            }
        }
        steps.extend(waits);
    }
    person.push(Did::Left);
    steps.extend([Step::Send(next), Step::UntilInputCloses]);
    (steps, person)
}

/// What a replay compares of what a chat sent: each request by its number, and
/// of the first ones only the version, since what the chat tells of itself
/// there may change.
fn sent(messages: impl Iterator<Item = Value>) -> Vec<Value> {
    let mut requests = 0;
    let messages = messages.map(|mut message| {
        if method(&message).is_some() && message.get("id").is_some() {
            requests += 1;
            message["id"] = json!(requests);
        }
        if method(&message) == Some("initialize") {
            message["params"] = json!(message["params"]["protocolVersion"]);
        }
        message
    });
    messages.collect()
}

/// A conversation as it was held again.
struct Held {
    questions: Vec<String>,
    /// What was told of, an event a line.
    told: Vec<String>,
    drawn: String,
}

impl Held {
    /// As a file beside the recording has it.
    fn text(&self) -> String {
        format!("{}\n\n{}", self.told.join("\n"), self.drawn)
    }
}

/// The text of `rows`, as the screen shows it without its colours.
fn plain(rows: &[Row]) -> String {
    let rows: Vec<String> = rows.iter().map(ToString::to_string).collect();
    rows.join("\n")
}

/// Holds the conversation at `path` again: what the chat sends is the same.
fn replay(path: &Path) -> Held {
    show(path, false)
}

fn show(path: &Path, interactive: bool) -> Held {
    let display = interactive.then(|| Arc::new(Interactive::new(std::time::Duration::ZERO)));
    let mut questions = Vec::new();
    static RUN: AtomicU64 = AtomicU64::new(1);
    let run = RUN.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().unwrap().to_str().unwrap();
    let recording = read(path);
    let dir = std::env::temp_dir().join(format!("telmoni-replay-{}-{run}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let folder = dir.to_str().unwrap().to_owned();
    let (script, file) = (dir.join("agent"), dir.join("sent"));
    let (steps, person) = stand_in(&recording, &folder, &file);
    plant_agent(&script, &steps);

    let (sender, events) = channel();
    let person = Arc::new(Mutex::new(Person {
        display: display.clone(),
        sender: sender.clone(),
        does: person.into(),
        due: 0,
        read: HashSet::new(),
        asked: HashMap::new(),
    }));
    let (from_agent, waited_for) = (sender.clone(), Arc::clone(&person));
    let agent = Process::start(Command::new(&script), &dir, None, move |message| {
        if matches!(&message, Incoming::Notification { method, .. } if method == NEXT) {
            waited_for.lock().unwrap().next();
        } else {
            let _ = from_agent.send(Event::Agent(0, message));
        }
    });
    let before: Vec<Value> = recording
        .iter()
        .filter_map(|passed| match passed {
            Passed::Sent(message) => Some(message.clone()),
            Passed::Said(_) => None,
        })
        .collect();
    let offered = match before[0]["params"]["protocolVersion"].as_u64() {
        Some(2) => Protocol::V2,
        _ => Protocol::V1,
    };
    let drawn = RefCell::new(Drawn {
        text: Vec::new(),
        person: Arc::clone(&person),
        asked: None,
    });
    let mut told = Vec::new();
    let mut follow = |source: &Source, event: &AgentEvent| match event {
        AgentEvent::Usage(Usage::Limit(limit)) if limit.name == TAKEN => {
            person.lock().unwrap().next();
        }
        event => {
            if let AgentEvent::PermissionRequest(request) = event {
                let mut person = person.lock().unwrap();
                let id = request.id.to_string();
                person.asked.insert(id.clone(), request.clone());
                if let Some(screen) = &display {
                    let frame = plain(&screen.frame(240, 80).unwrap()).replace(&folder, FOLDER);
                    questions.push(frame);
                    person.read.insert(id);
                    person.act();
                } else {
                    drawn.borrow_mut().asks(request);
                }
            }
            told.push(support::told::told(source, event).replace(&folder, FOLDER));
        }
    };
    let (held, stuck) = watched(&sender, || {
        let place = Place {
            thread: "recorded",
            cwd: &dir,
            first: "agent",
            offered: &|_| Offered::UpTo(offered),
            agents: Vec::new(),
            called: Vec::new(),
            reviews: None,
            folders: None,
            shared: None,
            others: &|_| Vec::new(),
            start: &|_, _| anyhow::bail!("no other agent is here"),
            record: None,
            files: None,
        };
        if let Some(screen) = &display {
            run_interactive(agent.unwrap(), &events, place, screen, &mut follow)
        } else {
            run_with_events(
                agent.unwrap(),
                &events,
                &mut Shared(&drawn),
                &mut Shared(&drawn),
                None,
                place,
                &mut follow,
            )
        }
    });
    let drawn = match display {
        Some(screen) => {
            let folded = plain(&screen.frame(240, 80).unwrap());
            if name.starts_with("fix.") {
                assert_eq!(folded.matches("│ ▸ ").count(), 5, "{folded}");
                assert!(!folded.contains("test adds ... ok"));
                assert!(!folded.contains("│ ± "));
            }
            let mut calls = folded.matches("│ ▸ ").count();
            if calls == 0 {
                folded
            } else {
                let press = |key| {
                    assert!(screen.key(key, std::time::Instant::now()).is_none());
                    plain(&screen.frame(240, 80).unwrap())
                };
                let mut selected = press(Key::Details);
                for _ in 0..80 {
                    if selected.contains("│ ▸ ") {
                        assert!(press(Key::Text(' ')).contains("│ ▾ "));
                        calls -= 1;
                        if calls == 0 {
                            break;
                        }
                    }
                    selected = press(Key::Left);
                }
                assert_eq!(calls, 0, "{name}");
                press(Key::Details)
            }
        }
        None => String::from_utf8(drawn.into_inner().text).unwrap(),
    };
    let drawn = drawn.replace(&folder, FOLDER);
    let now = kept(&file).into_iter().map(|message| {
        let message = message.to_string().replace(&folder, FOLDER);
        serde_json::from_str(&message).unwrap()
    });
    let (now, before) = (sent(now), sent(before.into_iter()));
    let _ = fs::remove_dir_all(&dir);
    for (at, (now, before)) in now.iter().zip(&before).enumerate() {
        assert_eq!(now, before, "message {at} of {name}\n{drawn}");
    }
    assert_eq!(now.len(), before.len(), "messages of {name}\n{drawn}");
    assert!(!stuck, "{name} waited for what never came\n{drawn}");
    held.unwrap_or_else(|why| panic!("{name}: {why:#}\n{drawn}"));
    Held {
        questions,
        told,
        drawn,
    }
}

/// The recordings, by name.
fn recordings() -> Vec<PathBuf> {
    let files = fs::read_dir(RECORDINGS).unwrap();
    let files = files.map(|file| file.unwrap().path());
    let mut files: Vec<_> = files
        .filter(|file| file.extension().is_some_and(|of| of == "acp"))
        .collect();
    files.sort();
    files
}

// Each recorded conversation sends, tells of and draws what it did, by the
// file of its name beside it. What it does instead is written where the
// failure says: where that is right, it takes the place of that file.
#[test]
fn a_recorded_conversation_is_held_again_as_it_was() {
    let recordings = recordings();
    assert!(!recordings.is_empty());
    let mut others = Vec::new();
    for path in &recordings {
        let expected = path.with_extension("told");
        let now = replay(path).text();
        if fs::read_to_string(&expected).unwrap_or_default() != now {
            let name = expected.file_name().unwrap();
            let instead = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
            fs::write(&instead, now).unwrap();
            others.push(format!("diff {} {}", expected.display(), instead.display()));
        }
    }
    assert!(others.is_empty(), "not as it was:\n{}", others.join("\n"));
}

// The same conversation is the same to the person, whichever version its agent
// speaks, and to whoever follows it. Only what a call holds, and what goes on
// beside a turn, is told of as each version has it.
#[test]
fn both_versions_of_a_conversation_come_to_the_same() {
    let mut pairs = 0;
    for v1 in recordings() {
        let name = v1.to_str().unwrap();
        let Some(conversation) = name.strip_suffix(".v1.acp") else {
            continue;
        };
        let v2 = PathBuf::from(format!("{conversation}.v2.acp"));
        if !v2.exists() {
            continue;
        }
        pairs += 1;
        let [v1, v2] = [&v1, &v2].map(|path| replay(path));
        let alike = |held: &Held| -> Vec<String> {
            let told = held.told.iter();
            let own = |line: &&String| {
                let (_, said) = line.split_once(": ").unwrap();
                let own = ["call ", "asks ", "changes ", "background "];
                own.iter().any(|kind| said.starts_with(kind))
            };
            told.filter(|line| !own(line)).cloned().collect()
        };
        assert_eq!(alike(&v1), alike(&v2), "{conversation}");
        assert_eq!(v1.drawn, v2.drawn, "{conversation}");
    }
    assert!(pairs > 0);
}

// Run each recording twice, including the actual input and display paths.
// The line view retains questions. The screen can only show them while open.
#[test]
fn both_displays_show_the_same_conversation() {
    for path in recordings() {
        let line = replay(&path);
        let screen = show(&path, true);
        assert_eq!(line.told, screen.told, "{path:?}");
        let mut open = screen.questions.iter();
        let mut transcript = line.drawn.lines();
        while let Some(row) = transcript.next() {
            if row.starts_with("? ") {
                let frame = open.next().expect("each approval has its own frame");
                let (_, body) = frame.split_once("\nApproval ").expect("approval heading");
                // The question fills the space between its heading and the
                // last four rows (the input between its lines, and the keys).
                // The next line of the chat may be an indented tool result.
                let mut body = body.lines();
                body.next();
                for _ in 0..4 {
                    body.next_back();
                }
                assert_eq!(body.next(), Some(row), "approval in {path:?}");
                for detail in body {
                    assert_eq!(transcript.next(), Some(detail), "approval in {path:?}");
                }
            } else {
                assert!(
                    screen.drawn.contains(row.trim()),
                    "{path:?} missing {row:?} in {}",
                    screen.drawn
                );
            }
        }
        assert!(open.next().is_none());
        assert!(!screen.drawn.contains("Waiting for approval"));
        assert!(!screen.drawn.contains("1) "));
        assert!(!screen.drawn.contains("The person wants"));
        assert!(!screen.drawn.contains("pub fn add"));
        let count = |text: &str| screen.drawn.matches(text).count();
        let name = path.file_name().unwrap().to_str().unwrap();
        if name.starts_with("fix.") {
            assert_eq!(count("$ cargo test"), 2);
            assert_eq!(count("$ cargo test  (failed)"), 1);
            assert_eq!(count("$ cargo test  (completed)"), 1);
            assert_eq!(count("test adds ... ok"), 1);
            assert_eq!(count("Fixed: `add` now adds, and the test passes."), 1);
            assert_eq!(count("I left it uncommitted."), 1);
            assert_eq!(count("answered · Yes"), 1);
            assert_eq!(count("answered · No"), 1);
            assert_eq!(count("Finished"), 1);
        } else if name.starts_with("stopped.") {
            assert_eq!(count("Permission 101 · cancelled"), 1);
            assert_eq!(count("(stopped)"), 2);
        } else if name.starts_with("unknown.") {
            assert_eq!(count("answered · Ask me tomorrow"), 1);
            assert_eq!(count("Stopped"), 1);
        }
    }
}
