//! A run's agent on a thread of its own, in a clone made for it.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::DISCONNECTED;
use crate::acp::{self, Agent, Answer, Incoming, RpcError, called, models, protocol};
use crate::auth::storage::private_dir;
use crate::chat::reviews::{asked, failed, refuse};
use crate::chat::snapshots::{GIT, RULES, Store};
use crate::chat::testing::STOPPED;
use crate::chat::{Event, START_LIMIT, snapshots};
use crate::transport::{printable, printable_error};

/// A run's checkout, in its own folder, and the folder beside it that
/// holds what is kept of it: its index and the ignore rules it began with.
const TREE: &str = "tree";

const OWN: &str = "own";

/// The checkout and the folder beside it in the folder `home`, a run's
/// own or a project's tests'.
pub(super) fn made_in(home: &Path) -> (PathBuf, PathBuf) {
    (home.join(TREE), home.join(OWN))
}

/// Who a commit made in a run's checkout is by: no person.
const NAME: &str = "Telmoni run";

const EMAIL: &str = "run@telmoni.invalid";

/// How Git is started to read a run's checkout, and where it then finds
/// the chat's store, the checkout and the run's own folder.
#[derive(Debug, Clone)]
pub struct View {
    /// The program, then its first arguments.
    pub start: Vec<OsString>,
    pub store: PathBuf,
    pub work: PathBuf,
    pub own: PathBuf,
}

/// What a run is started with.
#[derive(Debug, Clone)]
pub struct Start {
    /// Its number among what works beside the chat.
    pub id: usize,
    /// Its agent, by id, and the model the person named, by its id.
    pub agent: String,
    pub model: Option<String>,
    /// Its first message: the task, opened by the memories it is given.
    pub task: String,
    /// The snapshot of the chat's folder that its checkout begins as.
    pub base: String,
    /// The run's own folder, which its checkout is made in.
    pub home: PathBuf,
    /// The chat's store of snapshots.
    pub store: PathBuf,
    /// The developer's repository: the top of its working tree, the chat's
    /// folder from there, and the commit it is at, once it has one.
    pub top: PathBuf,
    pub within: PathBuf,
    pub head: Option<String>,
    /// The ignore rules the checkout is listed by, beyond its own files'.
    pub rules: Vec<u8>,
}

/// What a run says of itself.
#[derive(Debug)]
pub enum Update {
    /// Its agent has opened a session: its name, and its model's when it
    /// says.
    Working {
        title: String,
        model: Option<String>,
    },
    /// One update of its session, as its agent sent it.
    Heard(Box<protocol::SessionUpdate>),
    IncompleteUsage(Option<protocol::Meta>),
    Revised(Vec<protocol::ContentChunk>),
    Withdrawn(Value),
    /// Its agent asks permission: the request's id, and what it asks.
    Asks(Value, Box<protocol::RequestPermissionRequest>),
    /// Its turn ended, with its agent's answer or refusal; and its files
    /// then, by their snapshot, or why none was taken.
    Ended {
        result: Result<protocol::PromptResponse, RpcError>,
        files: Result<String, String>,
        retired: bool,
    },
    /// Its agent is gone, and how the run stands for it; and its files as
    /// that left them, where its checkout had been made.
    Gone {
        state: String,
        files: Option<Result<String, String>>,
    },
}

/// What a run's thread is sent.
enum Mail {
    From(Incoming),
    /// A message for its agent, its turn having ended.
    Prompt(String),
    /// The person's answer to the permission request of that id.
    Answer(Value, protocol::RequestPermissionResponse),
    Stop,
}

/// Control of one run, independent of the chat's own session.
pub struct Worker {
    cancelled: Arc<AtomicBool>,
    inbox: Sender<Mail>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Makes the run's checkout and starts its agent there on its task.
    /// `launch` starts the agent in the checkout, in the folder of it that
    /// is the chat's, and says where the agent finds that folder; `view`
    /// says how Git is started to read the checkout from then on.
    pub fn start(
        start: Start,
        events: Sender<Event>,
        launch: impl FnOnce(
            &Path,
            &Path,
            &AtomicBool,
            Box<dyn Fn(Incoming) + Send + Sync>,
        ) -> Result<(Agent, PathBuf)>
        + Send
        + 'static,
        view: impl FnOnce(&Path, &Path, &Path) -> Result<View> + Send + 'static,
    ) -> Self {
        let (inbox, received) = mpsc::channel();
        let messages = inbox.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&cancelled);
        let thread = std::thread::spawn(move || {
            let id = start.id;
            let update = |what| events.send(Event::Run(id, what)).is_ok();
            let mut files = None;
            let sink: Box<dyn Fn(Incoming) + Send + Sync> = Box::new(move |message| {
                let _ = messages.send(Mail::From(message));
            });
            let worked = work(
                &start,
                (&received, &stopped),
                &update,
                &mut files,
                |tree, within| launch(tree, within, &stopped, sink),
                view,
            );
            let state = match worked {
                Ok(Exit::Expired(files)) => {
                    update(Update::Ended {
                        result: Err(RpcError::stalled()),
                        files,
                        retired: true,
                    });
                    return;
                }
                Ok(Exit::Idle) => "ended".to_owned(),
                Ok(Exit::Stopped) => STOPPED.to_owned(),
                Err(why) => failed(&format!("{why:#}"), stopped.load(Ordering::Acquire)),
            };
            // Its agent has been stopped by now, and everything it started:
            // the checkout is as they left it.
            let files = files.map(|files: Store| recorded(&files));
            update(Update::Gone { state, files });
        });
        Self {
            cancelled,
            inbox,
            thread: Some(thread),
        }
    }

    /// Tells it to stop: its end follows as an update, like any other.
    pub(super) fn stop(&self) {
        self.cancelled.store(true, Ordering::Release);
        let _ = self.inbox.send(Mail::Stop);
    }

    /// Sends its agent `message`, its turn having ended.
    pub(super) fn prompt(&self, message: String) {
        let _ = self.inbox.send(Mail::Prompt(message));
    }

    /// Answers its agent's permission request `id` with `outcome`.
    pub(super) fn answer(&self, id: Value, outcome: protocol::RequestPermissionResponse) {
        let _ = self.inbox.send(Mail::Answer(id, outcome));
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The snapshot of a run's files as they are now, or why none was taken.
fn recorded(files: &Store) -> Result<String, String> {
    let taken = files.take(&mut || ());
    taken.map_err(|why| printable_error(&why))
}

enum Exit {
    Idle,
    Stopped,
    Expired(Result<String, String>),
}

/// A run from its checkout's making to its agent's end: how it stands
/// then. `files` is given the store that reads its checkout, once made.
fn work(
    start: &Start,
    (received, stopped): (&Receiver<Mail>, &AtomicBool),
    update: &dyn Fn(Update) -> bool,
    files: &mut Option<Store>,
    launch: impl FnOnce(&Path, &Path) -> Result<(Agent, PathBuf)>,
    view: impl FnOnce(&Path, &Path, &Path) -> Result<View>,
) -> Result<Exit> {
    let stops = || stopped.load(Ordering::Acquire);
    let branch = format!("telmoni/run-{}", start.id);
    let origin = Origin {
        top: &start.top,
        head: start.head.as_deref(),
        rules: &start.rules,
        branch: &branch,
    };
    let chat = (start.store.as_path(), start.within.as_path());
    let (tree, store) = laid_out(&origin, &start.home, chat, &start.base, view)?;
    let files = files.insert(store);
    if stops() {
        return Ok(Exit::Stopped);
    }
    let (mut agent, folder) = launch(&tree, &start.within)?;
    if stops() {
        return Ok(Exit::Stopped);
    }
    let started = acp::started(request(&mut agent, received, acp::initialize())?)?;
    let opened = acp::opened(request(&mut agent, received, acp::new_session(&folder))?)?;
    let session = &opened.session_id.to_string();
    let title = called(&started);
    let offered = opened.config_options.as_deref().and_then(models);
    let model = on_model(
        &mut agent,
        received,
        session,
        offered,
        start.model.as_deref(),
    )?;
    if stops() || !update(Update::Working { title, model }) {
        return Ok(Exit::Stopped);
    }
    let mut message = start.task.clone();
    loop {
        let prompt = asked(
            &mut agent,
            acp::prompt(session, [message.as_str()]),
            DISCONNECTED,
        )?;
        let result = loop {
            match received.recv() {
                Ok(Mail::From(Incoming::Expired(id))) if id == prompt => {
                    // The worker can still write until its process group stops.
                    drop(agent);
                    return Ok(Exit::Expired(recorded(files)));
                }
                Ok(Mail::From(Incoming::Response { id, result })) if id == prompt => {
                    break acp::turn(result);
                }
                Ok(Mail::From(Incoming::Update(heard))) => {
                    if !update(Update::Heard(heard)) {
                        return Ok(Exit::Stopped);
                    }
                }
                Ok(Mail::From(Incoming::IncompleteUsage(meta))) => {
                    if !update(Update::IncompleteUsage(meta)) {
                        return Ok(Exit::Stopped);
                    }
                }
                Ok(Mail::From(Incoming::Revised(chunks))) => {
                    if !update(Update::Revised(chunks)) {
                        return Ok(Exit::Stopped);
                    }
                }
                Ok(Mail::From(Incoming::Withdrawn(id))) => {
                    if !update(Update::Withdrawn(id)) {
                        return Ok(Exit::Stopped);
                    }
                }
                Ok(Mail::From(Incoming::Permission { id, request })) => {
                    if !update(Update::Asks(id, request)) {
                        return Ok(Exit::Stopped);
                    }
                }
                Ok(Mail::From(Incoming::Closed)) => bail!(DISCONNECTED),
                Ok(Mail::Answer(id, outcome)) => agent.respond(&id, outcome)?,
                Ok(Mail::From(_) | Mail::Prompt(_)) => {}
                Ok(Mail::Stop) | Err(_) => return Ok(Exit::Stopped),
            }
        };
        let taken = recorded(files);
        if !update(Update::Ended {
            result,
            files: taken,
            retired: false,
        }) {
            return Ok(Exit::Stopped);
        }
        // Its turn over, it waits to be sent back, or for its end.
        message = loop {
            match received.recv() {
                Ok(Mail::Prompt(message)) => break message,
                Ok(Mail::From(Incoming::Closed)) => return Ok(Exit::Idle),
                Ok(Mail::From(other)) => refuse(&mut agent, other, DISCONNECTED)?,
                Ok(Mail::Answer(..)) => {}
                Ok(Mail::Stop) | Err(_) => return Ok(Exit::Stopped),
            }
        };
    }
}

/// What a checkout is made from: the developer's repository and the commit
/// it is at, the ignore rules it is listed by, and the branch it is on.
pub(in crate::chat) struct Origin<'a> {
    pub(in crate::chat) top: &'a Path,
    pub(in crate::chat) head: Option<&'a str>,
    pub(in crate::chat) rules: &'a [u8],
    pub(in crate::chat) branch: &'a str,
}

/// A checkout of `origin` made in the folder `home`, the snapshot `snapshot`
/// of the chat's `store` laid out in it as `view` sees it: the checkout, and
/// its store.
pub(in crate::chat) fn laid_out(
    origin: &Origin<'_>,
    home: &Path,
    (store, within): (&Path, &Path),
    snapshot: &str,
    view: impl FnOnce(&Path, &Path, &Path) -> Result<View>,
) -> Result<(PathBuf, Store)> {
    let (tree, own) = made_in(home);
    checkout(origin, &tree, &own)?;
    let view = view(&tree, store, &own)?;
    let apart = Store::apart(store, &tree, within, &own, view)?;
    apart.lay_out(snapshot)?;
    Ok((tree, apart))
}

/// Makes a checkout's own folder, a run's or a project's tests': a clone
/// of the developer's repository at the commit it is at, on a branch of
/// its own, and beside it the ignore rules it is listed by. ⚠ The
/// repository is copied whole and only read: no file of the copy is one of
/// its own, and nothing it or the person's settings name is started.
fn checkout(origin: &Origin<'_>, tree: &Path, own: &Path) -> Result<()> {
    private_dir(own)?;
    if tree.symlink_metadata().is_ok() {
        bail!("its checkout is already there");
    }
    let git = |cwd: &Path| {
        let mut git = snapshots::sealed(GIT, cwd);
        git.env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["-c", "core.hooksPath=/dev/null"]);
        git
    };
    let copied = snapshots::run(
        git(own)
            .args(["clone", "--quiet", "--no-local", "--no-checkout"])
            .args(["--template=", "--"])
            .arg(origin.top)
            .arg(tree),
        None,
    );
    copied.context("copying the repository")?;
    let branch = origin.branch;
    let at = match origin.head {
        Some(head) => vec!["checkout", "--quiet", "-B", branch, head],
        // No commit yet: the branch is named, and holds nothing.
        None => vec!["checkout", "--quiet", "-b", branch],
    };
    snapshots::run(git(tree).args(at), None).context("checking the copy out")?;
    for (key, value) in [("user.name", NAME), ("user.email", EMAIL)] {
        snapshots::run(git(tree).args(["config", key, value]), None)?;
    }
    // The copy has no way back to the repository it was made from.
    let _ = snapshots::run(
        git(tree).args(["config", "--unset", "remote.origin.url"]),
        None,
    );
    std::fs::write(own.join(RULES), origin.rules)?;
    Ok(())
}

/// Puts the run's session on the model the person named, and returns the
/// name of the model it is on, when its agent says. ⚠ A run never works on
/// another model than the one named: where its agent is not on it, and
/// cannot be put on it, the run does not start.
fn on_model(
    agent: &mut Agent,
    received: &Receiver<Mail>,
    session: &str,
    offered: Option<(String, acp::Offer)>,
    wanted: Option<&str>,
) -> Result<Option<String>> {
    let Some(wanted) = wanted else {
        return Ok(offered.map(|(_, offer)| printable(offer.current_name())));
    };
    let Some((option, mut offer)) = offered else {
        bail!("its agent offers no choice of model");
    };
    if !offer.choices.iter().any(|choice| choice.id == wanted) {
        bail!("its agent offers no model `{}`", printable(wanted));
    }
    if offer.current != wanted {
        let answer = request(agent, received, acp::set_option(session, &option, wanted))?;
        let said = match &answer {
            Answer::Options(options) => models(options),
            _ => None,
        };
        match said {
            Some((_, now)) => offer = now,
            // It agreed and said no more: the model is the one asked for.
            None => wanted.clone_into(&mut offer.current),
        }
        if offer.current != wanted {
            bail!(
                "its agent kept the model {}",
                printable(offer.current_name())
            );
        }
    }
    Ok(Some(printable(offer.name(wanted))))
}

/// Sends the run's agent a request made as it starts, and waits for its
/// answer.
fn request(
    agent: &mut Agent,
    received: &Receiver<Mail>,
    asking: protocol::ClientRequest,
) -> Result<Answer> {
    let method = asking.method().to_owned();
    let id = asked(agent, asking, DISCONNECTED)?;
    let until = Instant::now() + START_LIMIT;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match received.recv_timeout(left) {
            Ok(Mail::From(Incoming::Response { id: got, result })) if got == id => {
                return result.map_err(|refusal| {
                    if refusal.wants_sign_in() {
                        anyhow::anyhow!(
                            "its agent is not signed in: sign in to it with its own program"
                        )
                    } else {
                        anyhow::anyhow!(
                            "its agent refused {method}: {}",
                            printable(&refusal.message)
                        )
                    }
                });
            }
            Ok(Mail::From(other)) => refuse(agent, other, DISCONNECTED)?,
            Ok(Mail::Answer(..) | Mail::Prompt(_)) => {}
            Ok(Mail::Stop) | Err(RecvTimeoutError::Disconnected) => bail!(STOPPED),
            Err(RecvTimeoutError::Timeout) => bail!("its agent did not finish starting"),
        }
    }
}
