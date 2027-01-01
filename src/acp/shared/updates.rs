//! What an agent has told of a session. Each thing is told on once, all of
//! it, and as part of the turn it began in.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Value;

use super::call::{Block, Call, How, Said};
use super::event::{
    AgentEvent, Content, Context, FileChange, FileChanges, Limit, Message, Permission, Plan,
    Tokens, ToolCall, Usage,
};
use super::message::{each, text};
use super::session::Asked;

/// Something that happened in a session, and the turn that is part of.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Happened {
    pub(crate) session: Arc<str>,
    pub(crate) turn: Option<usize>,
    pub(crate) event: AgentEvent,
}

/// What one session has told so far.
pub(crate) struct Told {
    session: Arc<str>,
    /// The turn that goes on, by its number: none between turns.
    pub(crate) turn: Option<usize>,
    /// The turn each message began in, by whether it is a thought and its id.
    messages: HashMap<(bool, String), Option<usize>>,
    /// Its calls, in the order they began.
    calls: Vec<Held>,
    /// The ids of the calls that were let go of once they were over.
    over: HashSet<String>,
    /// Its plans as last told, by their ids, each with the turn that was in.
    plans: HashMap<Option<String>, (Option<usize>, Plan)>,
    context: Context,
}

struct Held {
    call: Arc<Call>,
    /// The turn it began in.
    turn: Option<usize>,
    /// Whether anything has been told of it but by a request to allow it.
    told: bool,
    /// Whether the last answer about it was a no.
    no: bool,
    /// The changes to files last told of it.
    changes: Vec<FileChange>,
    /// The requests to allow it that are yet to be answered.
    open: Vec<Open>,
}

/// A request to allow something. ⚠ What it asks is its own: another about the
/// same call says nothing of it.
struct Open {
    request: Permission,
    /// What it says of what it asks for that its call does not have so.
    own: Said,
}

impl Open {
    /// Takes what its agent `said` of the call: the request as it is by that,
    /// where it asks for something else.
    fn hear(&mut self, said: &Said, how: How) -> Option<AgentEvent> {
        let mut call = Call::clone(&self.request.call);
        // What the call prints meanwhile is none of what it asks.
        let said = Said {
            piece: None,
            ..said.clone()
        };
        call.hear(said, how);
        call.hear(self.own.clone(), How::Proposed);
        let other = call.asks_other(&self.request.call);
        self.request.call = Arc::new(call);
        other.then(|| AgentEvent::PermissionRequest(self.request.clone()))
    }
}

impl Held {
    /// What there is to tell of it: all of it where anything is another than
    /// it was, and its changes to files where those are.
    fn news(&mut self, changed: bool) -> Vec<AgentEvent> {
        let mut news = Vec::new();
        if changed {
            news.push(AgentEvent::ToolCall(ToolCall {
                begins: !std::mem::replace(&mut self.told, true),
                call: Arc::clone(&self.call),
            }));
        }
        if let Some(now) = self.call.makes()
            && !now.iter().copied().eq(&self.changes)
        {
            self.changes = now.into_iter().cloned().collect();
            news.push(AgentEvent::FileChanges(FileChanges {
                call: self.call.id.clone(),
                changes: self.changes.clone(),
            }));
        }
        news
    }

    /// Gives it up as one that will not end any more.
    fn given_up(&mut self) -> Vec<AgentEvent> {
        Arc::make_mut(&mut self.call).give_up();
        self.news(true)
    }
}

impl Told {
    pub(crate) fn new(session: &str) -> Self {
        Self {
            session: Arc::from(session),
            turn: None,
            messages: HashMap::new(),
            calls: Vec::new(),
            over: HashSet::new(),
            plans: HashMap::new(),
            context: Context::default(),
        }
    }

    pub(crate) fn recalls(&mut self, context: Context) {
        self.context = context;
    }

    pub(crate) fn session(&self) -> &Arc<str> {
        &self.session
    }

    /// `events` of this session, as part of `turn`.
    fn of(&self, turn: Option<usize>, events: Vec<AgentEvent>) -> Vec<Happened> {
        let session = &self.session;
        let events = events.into_iter().map(|event| Happened {
            session: Arc::clone(session),
            turn,
            event,
        });
        events.collect()
    }

    /// `event` of this session, now.
    pub(crate) fn now(&self, event: AgentEvent) -> Vec<Happened> {
        self.of(self.turn, vec![event])
    }

    /// What `update` tells of what both versions have alike: what the agent
    /// says, its plans and what it uses. ⚠ One that is not as the protocol
    /// has it tells nothing.
    pub(crate) fn read(&mut self, update: &Value) -> Vec<Happened> {
        let kind = text(update, "sessionUpdate").unwrap_or_default();
        match kind {
            "agent_message_chunk" | "agent_message" | "agent_thought_chunk" | "agent_thought" => {
                self.message(kind, update).unwrap_or_default()
            }
            "plan" | "plan_update" | "plan_removed" => match Plan::read(update) {
                Some(plan) if self.plans(&plan, Plan::partly(update)) => {
                    self.now(AgentEvent::Plan(plan))
                }
                _ => Vec::new(),
            },
            "usage_update" => {
                let mut usage = Vec::new();
                if self.context.hear(update) {
                    usage.push(Usage::Context(self.context.clone()));
                }
                usage.extend(Limit::read(update).map(Usage::Limit));
                self.of(
                    self.turn,
                    usage.into_iter().map(AgentEvent::Usage).collect(),
                )
            }
            "token_usage" => match Tokens::of_call(&update["usage"]) {
                Some(tokens) => self.now(AgentEvent::Usage(Usage::Tokens(tokens))),
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// ⚠ Whether content comes after what a message has, or in the place of
    /// it, is told by the `kind` of `update` alone, never by how that is
    /// written. Only null, or a list with nothing in it, takes back what a
    /// message said: content that cannot be read is no word that there is
    /// none, whether it is a list or one block. And only what names a message
    /// can take the place of what that said: told whole with no id, it is
    /// more of what the agent says, and of a message never told nothing is
    /// taken back. Nor does a list take the place of anything in which
    /// something cannot be read: what stood stands.
    fn message(&mut self, kind: &str, update: &Value) -> Option<Vec<Happened>> {
        let (thought, chunk) = (kind.contains("thought"), kind.ends_with("_chunk"));
        let id = text(update, "messageId").map(str::to_owned);
        let whole = !chunk && id.is_some();
        let told = |id: &String| self.messages.contains_key(&(thought, id.clone()));
        let stands = whole && id.as_ref().is_some_and(told);
        let blocks: Vec<Block> = match update.get("content")? {
            all @ Value::Array(items) => {
                let read = each(all, Block::read)?;
                if stands && read.len() < items.len() {
                    return None;
                }
                read
            }
            one @ Value::Object(_) => vec![Block::read(one)?],
            Value::Null if !chunk => Vec::new(),
            _ => return None,
        };
        let content = if whole && (stands || !blocks.is_empty()) {
            Content::Whole(blocks)
        } else {
            (!blocks.is_empty()).then_some(Content::Chunk(blocks))?
        };
        let turn = match &id {
            Some(id) => *self
                .messages
                .entry((thought, id.clone()))
                .or_insert(self.turn),
            None => self.turn,
        };
        let message = Message { id, content };
        let event = if thought {
            AgentEvent::Thinking(message)
        } else {
            AgentEvent::Text(message)
        };
        Some(self.of(turn, vec![event]))
    }

    /// Keeps `plan`, read whole or only `partly`: whether it tells of
    /// anything. By the protocol the end of one that is not known here is
    /// none. ⚠ One read only partly takes the place of none that stands.
    fn plans(&mut self, plan: &Plan, partly: bool) -> bool {
        let id = match plan {
            Plan::Items { id, .. } => id.clone(),
            Plan::Markdown { id, .. } | Plan::Other { id, .. } => Some(id.clone()),
            Plan::Removed { id } => return self.plans.remove(&Some(id.clone())).is_some(),
        };
        if partly && self.plans.contains_key(&id) {
            return false;
        }
        let now = (self.turn, plan.clone());
        let before = self.plans.insert(id, now);
        !before.is_some_and(|(turn, before)| turn == self.turn && before == *plan)
    }

    /// The call `id`, begun where there is none.
    fn held(&mut self, id: &str) -> &mut Held {
        let at = self.calls.iter().rposition(|held| held.call.id == id);
        let at = at.unwrap_or_else(|| {
            self.calls.push(Held {
                call: Arc::new(Call::begun(id)),
                turn: self.turn,
                told: false,
                no: false,
                changes: Vec::new(),
                open: Vec::new(),
            });
            self.calls.len() - 1
        });
        &mut self.calls[at]
    }

    /// Drops the calls of the id `id` that `other` says are not the one it is
    /// of by now: the last of them, and what there is to tell of each that
    /// never ended.
    fn gives_way(
        &mut self,
        id: &str,
        other: impl Fn(&Held) -> bool,
    ) -> (Option<Held>, Vec<Happened>) {
        let its = |held: &mut Held| held.call.id == id && other(held);
        let mut gone: Vec<Held> = self.calls.extract_if(.., its).collect();
        let mut happened = Vec::new();
        for held in &mut gone {
            if held.told && !held.call.status.is_over() {
                let news = held.given_up();
                happened.extend(self.of(held.turn, news));
            }
        }
        (gone.pop(), happened)
    }

    /// Takes what is `said` of the call `id`, told of as `how`, and what it
    /// `prints` by that, or says it does no more, each being news or not. ⚠
    /// The word that a call begins is of a new one, under whatever id, but for
    /// one of this turn that still goes on. Without that word, nothing more is
    /// told of one that was let go of, unless it is said not to be over:
    /// something goes on then that a person is to see.
    pub(crate) fn call(
        &mut self,
        id: &str,
        how: How,
        said: Said,
        prints: impl FnOnce(&mut Call) -> bool,
    ) -> Vec<Happened> {
        let goes_on = said.status.is_some_and(|status| !status.is_over());
        if self.over.contains(id) && how != How::Announced && !goes_on {
            return Vec::new();
        }
        self.over.remove(id);
        let mut happened = Vec::new();
        if how == How::Announced {
            let turn = self.turn;
            let other = |held: &Held| held.turn != turn || held.call.status.is_over();
            happened = self.gives_way(id, other).1;
        }
        let held = self.held(id);
        let open = held.open.iter_mut();
        let asks: Vec<_> = open.filter_map(|open| open.hear(&said, how)).collect();
        let call = Arc::make_mut(&mut held.call);
        let changed = call.hear(said, how);
        let changed = prints(call) || changed || !held.told;
        let (turn, mut news) = (held.turn, held.news(changed));
        news.extend(asks);
        happened.extend(self.of(turn, news));
        happened
    }

    /// Puts the call `id`, or none, to `request`, a request to allow it: with
    /// what that `said` of it, which by the protocol is an update of the call
    /// too, and what it says of its `own` beside that. ⚠ One that is over may
    /// have had its id, and where one is given out `again`, any of an earlier
    /// turn: what is said from here on is not of that one, though this may
    /// still be of its kind.
    pub(crate) fn asked(
        &mut self,
        mut request: Permission,
        id: Option<&str>,
        again: bool,
        said: Said,
        own: Said,
    ) -> Asked {
        let session = Arc::clone(&self.session);
        let now = self.turn;
        let Some(id) = id else {
            let mut call = Call::default();
            call.hear(said, How::Proposed);
            call.hear(own, How::Proposed);
            request.call = Arc::new(call);
            return Asked {
                session,
                turn: now,
                request,
                before: Vec::new(),
            };
        };
        self.over.remove(id);
        let other = |held: &Held| held.call.status.is_over() || again && held.turn != now;
        let (gone, before) = self.gives_way(id, other);
        let held = self.held(id);
        let call = Arc::make_mut(&mut held.call);
        if let Some(gone) = gone.filter(|gone| gone.turn == now) {
            call.kind = gone.call.kind;
        }
        call.hear(said, How::Proposed);
        let mut asks = call.clone();
        asks.hear(own.clone(), How::Proposed);
        request.call = Arc::new(asks);
        held.open.push(Open {
            request: request.clone(),
            own,
        });
        Asked {
            session,
            turn: held.turn,
            request,
            before,
        }
    }

    /// The request `id` for a permission has ended, by an answer that `refuses`
    /// it or not, or by none where its agent took it back: what there is to
    /// tell of its call, where that is not to be made. ⚠ The last answer about
    /// it decides, once no other request about it is open.
    pub(crate) fn answered(&mut self, id: &Value, refuses: Option<bool>) -> Option<Vec<Happened>> {
        let its = |open: &Open| open.request.id == *id;
        let mut calls = self.calls.iter_mut();
        let asked = calls.find_map(|held| {
            let at = held.open.iter().position(its)?;
            let open = held.open.remove(at);
            Some((held, open.request.call))
        });
        let Some((held, asked)) = asked else {
            // It was about no call, or none that is still held.
            return (refuses == Some(true)).then(Vec::new);
        };
        if let Some(refuses) = refuses {
            held.no = refuses;
            Arc::make_mut(&mut held.call).answered(&asked, refuses);
        }
        if !held.no || !held.open.is_empty() {
            return None;
        }
        Arc::make_mut(&mut held.call).refuse();
        let (turn, news) = (held.turn, held.news(false));
        Some(self.of(turn, news))
    }

    /// Whether a report can start a call of this turn without its own request.
    pub(crate) fn can_start(&self, id: &str) -> bool {
        self.calls
            .iter()
            .rev()
            .find(|held| held.call.id == id)
            .is_none_or(|held| {
                held.turn == self.turn && !held.call.has_begun() && !held.call.was_asked_for()
            })
    }

    /// The last of its calls that `is` the one looked for.
    pub(crate) fn find(&self, is: impl Fn(&Call) -> bool) -> Option<&Arc<Call>> {
        let mut calls = self.calls.iter().rev().map(|held| &held.call);
        calls.find(|call| is(call))
    }

    /// Its calls that `are` what is looked for, in the order they began.
    pub(crate) fn those(&self, are: impl Fn(&Call) -> bool) -> impl Iterator<Item = &Arc<Call>> {
        let calls = self.calls.iter().map(|held| &held.call);
        calls.filter(move |call| are(call))
    }

    /// Whether the call `id` was let go of once it was over.
    pub(crate) fn was_over(&self, id: &str) -> bool {
        self.over.contains(id)
    }

    /// Gives up the calls of this turn that are not over, or `all` such, but
    /// for those that `goes_on` tells of: nothing more is to come of them. ⚠
    /// Where their agent says more all the same, that stands.
    pub(crate) fn settle(&mut self, all: bool, goes_on: impl Fn(&Call) -> bool) -> Vec<Happened> {
        let (turn, mut happened) = (self.turn, Vec::new());
        for held in &mut self.calls {
            let its = held.told && (all || held.turn == turn);
            if its && !held.call.status.is_over() && !goes_on(&held.call) {
                happened.push((held.turn, held.given_up()));
            }
        }
        let of = |(turn, news)| self.of(turn, news);
        happened.into_iter().flat_map(of).collect()
    }

    /// Its agent is gone, or nobody hears it any more: nothing of it goes on.
    /// Gives up each call that is not over, and tells once more of each that
    /// is, where a command of it was said to print on behind its end.
    pub(crate) fn ends(&mut self) -> Vec<Happened> {
        let mut happened = self.settle(true, |_| false);
        let mut silenced = Vec::new();
        for held in &mut self.calls {
            if held.told && held.call.output().running {
                Arc::make_mut(&mut held.call).prints_no_more();
                silenced.push((held.turn, held.news(true)));
            }
        }
        let of = |(turn, news)| self.of(turn, news);
        happened.extend(silenced.into_iter().flat_map(of));
        happened
    }

    /// The calls that show what `terminal` prints, by their ids.
    pub(crate) fn showing(&self, terminal: &str) -> Vec<String> {
        let calls = self.those(|call| call.shows_terminal(terminal));
        calls.map(|call| call.id.clone()).collect()
    }

    /// Lets go of what its calls held that are over, but for those that
    /// `goes_on` tells of, and of those it only asked about and that were
    /// refused: only that there were such calls is kept. ⚠ One that was
    /// allowed may be made though its agent has told nothing of it. And one
    /// whose command was said to print on is held until that is over, or
    /// [`Self::ends`] could not say so.
    pub(crate) fn lets_go(&mut self, goes_on: impl Fn(&Call) -> bool) {
        let over = |held: &mut Held| {
            let refused = held.no && held.open.is_empty();
            let ended = held.call.status.is_over() || refused && !held.told;
            ended && !goes_on(&held.call) && !held.call.output().running
        };
        let gone = self.calls.extract_if(.., over);
        self.over.extend(gone.map(|held| held.call.id.clone()));
    }
}
