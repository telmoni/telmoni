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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::acp::shared::call::{Part, Status, is_whole};

    #[test]
    fn the_same_id_can_carry_an_answer_and_a_thought() {
        let words = json!({"type":"text","text":"one"});
        let mut told = Told::new("s");
        told.turn = Some(1);
        for kind in ["agent_message", "agent_thought"] {
            let event = |content| {
                let message = Message {
                    id: Some("1".to_owned()),
                    content,
                };
                let event = match kind {
                    "agent_message" => AgentEvent::Text(message),
                    _ => AgentEvent::Thinking(message),
                };
                vec![Happened {
                    session: Arc::from("s"),
                    turn: Some(1),
                    event,
                }]
            };
            let one = || vec![Block::Text("one".to_owned())];
            let chunk =
                json!({"sessionUpdate":format!("{kind}_chunk"),"messageId":"1","content":words});
            assert_eq!(told.read(&chunk), event(Content::Chunk(one())));
            let mut whole = json!({"sessionUpdate":kind,"messageId":"1"});
            assert_eq!(told.read(&whole), []);
            whole["content"] = json!([words]);
            assert_eq!(told.read(&whole), event(Content::Whole(one())));
            whole["content"] = Value::Null;
            assert_eq!(told.read(&whole), event(Content::Whole(Vec::new())));
        }
    }

    /// ⚠ Only null, or a list with nothing in it, takes back what a message
    /// said. What nobody can read tells nothing, whether it stands for one
    /// block or for a list of them.
    #[test]
    fn what_nobody_can_read_of_a_message_tells_nothing() {
        let unread = [
            json!({"type":"text","text":5}),
            json!({"type":"text","text":null}),
            json!({"type":"text"}),
            json!({"text":["one"]}),
            json!({}),
            json!([{"type":"text","text":5}]),
            json!([{"type":"text"},{}]),
            json!([5]),
            json!([null]),
            json!("one"),
            json!(5),
            json!(true),
        ];
        let mut told = Told::new("s");
        for kind in ["agent_message", "agent_thought"] {
            let says = |whole: bool, content: &Value| {
                let kind = if whole {
                    kind.to_owned()
                } else {
                    format!("{kind}_chunk")
                };
                json!({"sessionUpdate":kind,"messageId":"1","content":content})
            };
            for content in &unread {
                for whole in [false, true] {
                    let said = says(whole, content);
                    assert_eq!(told.read(&said), [], "{said}");
                }
            }
            for nothing in [json!(null), json!([])] {
                assert_eq!(told.read(&says(false, &nothing)), [], "{nothing}");
                // Of a message that was told: of none, nothing is taken back.
                let said = json!({"type":"text","text":"one"});
                assert_eq!(told.read(&says(false, &said)).len(), 1, "{nothing}");
                let taken = told.read(&says(true, &nothing));
                let [Happened { event, .. }] = &taken[..] else {
                    panic!("{nothing}: {taken:?}");
                };
                let (AgentEvent::Text(message) | AgentEvent::Thinking(message)) = event else {
                    panic!("{nothing}: {taken:?}");
                };
                assert_eq!(message.content, Content::Whole(Vec::new()), "{nothing}");
            }
        }
    }

    /// What each of `happened` says, by the id of its message.
    fn contents(happened: Vec<Happened>) -> Vec<(Option<String>, Content)> {
        let said = happened.into_iter().map(|told| match told.event {
            AgentEvent::Text(message) | AgentEvent::Thinking(message) => {
                (message.id, message.content)
            }
            other => panic!("{other:?}"),
        });
        said.collect()
    }

    /// ⚠ A message told whole takes the place of what was said under its id
    /// alone. One that names no message is more of what its agent says: it
    /// can take the place of none, and null takes nothing back there. Nor is
    /// anything taken back of a message that was never told.
    #[test]
    fn a_message_told_whole_takes_only_its_own_place() {
        let text = |text: &str| json!({"type":"text","text":text});
        let more = |text: &str| Content::Chunk(vec![Block::Text(text.to_owned())]);
        for kind in ["agent_message", "agent_thought"] {
            let mut told = Told::new("s");
            let mut whole = |fields: Value| {
                let mut said = fields;
                said["sessionUpdate"] = json!(kind);
                contents(told.read(&said))
            };
            assert_eq!(whole(json!({"content":text("A")})), [(None, more("A"))]);
            assert_eq!(whole(json!({"content":[text("B")]})), [(None, more("B"))]);
            let odd = json!({"messageId":5,"content":text("C")});
            assert_eq!(whole(odd), [(None, more("C"))]);
            for nothing in [json!(null), json!([])] {
                assert_eq!(whole(json!({"content":nothing})), [], "{nothing}");
                let never = json!({"messageId":"m","content":nothing});
                assert_eq!(whole(never), [], "{nothing}");
            }
            let id = Some("m".to_owned());
            let first = whole(json!({"messageId":"m","content":text("D")}));
            let all = Content::Whole(vec![Block::Text("D".to_owned())]);
            assert_eq!(first, [(id.clone(), all)]);
            let taken = whole(json!({"messageId":"m","content":null}));
            assert_eq!(taken, [(id, Content::Whole(Vec::new()))]);
        }
    }

    /// ⚠ A list told in the place of what a message said, in which something
    /// cannot be read, takes the place of nothing: what stood stands. Told
    /// for the first time, a message is what can be read of it, as is what is
    /// added to one.
    #[test]
    fn a_message_only_partly_read_takes_no_place() {
        let text = |text: &str| json!({"type":"text","text":text});
        for kind in ["agent_message", "agent_thought"] {
            let mut told = Told::new("s");
            let mut says = |whole: bool, content: Value| {
                let kind = if whole {
                    kind.to_owned()
                } else {
                    format!("{kind}_chunk")
                };
                told.read(&json!({"sessionUpdate":kind,"messageId":"m","content":content}))
            };
            let hello = || vec![Block::Text("Hello".to_owned())];
            let partly = json!([text("Hello"), {"type":"text","text":5}]);
            let first = contents(says(true, partly.clone()));
            assert_eq!(first, [(Some("m".to_owned()), Content::Whole(hello()))]);
            assert_eq!(says(true, partly), []);
            for unread in [json!(5), json!(null), json!({}), json!({"type":"text"})] {
                let partly = json!([text("Hello"), unread]);
                assert_eq!(says(true, partly.clone()), [], "{unread}");
                let added = contents(says(false, partly));
                let more = (Some("m".to_owned()), Content::Chunk(hello()));
                assert_eq!(added, [more], "{unread}");
            }
            // All of it read, it takes the place: also with what is no text.
            let whole = json!([text("Hi"), {"type":"image","uri":"file:///a.png"}]);
            assert_eq!(says(true, whole).len(), 1);
        }
    }

    /// ⚠ So it is with a plan: one in which a step cannot be read takes the
    /// place of none that stands, and is what can be read of it where none
    /// does.
    #[test]
    fn a_plan_only_partly_read_takes_no_place() {
        let step = |content: &str| json!({"content":content,"priority":"low","status":"pending"});
        for with_id in [false, true] {
            let mut told = Told::new("s");
            let mut says = |entries: Value| {
                told.read(&if with_id {
                    json!({"sessionUpdate":"plan_update",
                        "plan":{"type":"items","planId":"p","entries":entries}})
                } else {
                    json!({"sessionUpdate":"plan","entries":entries})
                })
            };
            let partly = json!([step("A"), {"content":5}]);
            assert_eq!(says(partly.clone()).len(), 1);
            let whole = json!([step("A"), step("B")]);
            assert_eq!(says(whole.clone()).len(), 1);
            for unread in [json!({"content":5}), json!({}), json!(5), json!(null)] {
                assert_eq!(says(json!([step("A"), unread])), [], "{unread}");
            }
            // It stands as it was: said again so, it is no news.
            assert_eq!(says(whole), []);
            assert_eq!(says(json!([step("A")])).len(), 1);
        }
    }

    /// Each call as `told` last had it, by its turn: what is told as one ends
    /// in `turn`, for the state `status` said of the call `t`.
    fn says(told: &mut Told, how: How, status: Status) -> Vec<(Option<usize>, bool, Status)> {
        let said = Said {
            status: Some(status),
            ..Said::default()
        };
        let happened = told.call("t", how, said, |_| false);
        let calls = happened.into_iter().filter_map(|told| match told.event {
            AgentEvent::ToolCall(ToolCall { begins, call }) => {
                Some((told.turn, begins, call.status))
            }
            _ => None,
        });
        calls.collect()
    }

    /// ⚠ A call that was said to print on behind its end is held until that
    /// is over, whatever turn begins meanwhile: once its agent is gone, it is
    /// told to print no more, once.
    #[test]
    fn a_call_that_prints_on_is_held_until_that_is_over() {
        let mut told = Told::new("s");
        told.turn = Some(1);
        says(&mut told, How::Announced, Status::Completed);
        let more = told.call("t", How::Reported, Said::default(), |call| {
            call.prints_more("on\n", true);
            true
        });
        assert_eq!(more.len(), 1);
        told.lets_go(|_| false);
        told.turn = Some(2);
        let ended = told.ends();
        let [Happened { turn, event, .. }] = &ended[..] else {
            panic!("{ended:?}");
        };
        let AgentEvent::ToolCall(ToolCall { call, .. }) = event else {
            panic!("{ended:?}");
        };
        assert_eq!((*turn, call.output().running), (Some(1), false));
        assert_eq!(told.ends(), []);
        // Over by then, it is let go of like any other.
        told.lets_go(|_| false);
        assert!(told.was_over("t"));
    }

    /// ⚠ What is told late of a call belongs to the turn that began in; what
    /// has the id of one that was let go of is a new call only where that is
    /// said, or where something goes on.
    #[test]
    fn a_call_is_told_as_part_of_the_turn_it_began_in() {
        use Status::{Cancelled, Completed, InProgress};
        let mut told = Told::new("s");
        told.turn = Some(1);
        let reported = How::Reported;
        let begun = [(Some(1), true, InProgress)];
        assert_eq!(says(&mut told, reported, InProgress), begun);
        // Only said again.
        assert_eq!(says(&mut told, reported, InProgress), []);
        told.lets_go(|_| false);
        told.turn = None;
        assert_eq!(
            says(&mut told, reported, Completed),
            [(Some(1), false, Completed)]
        );
        // Let go of, now that it is over: a word on its end is no other call.
        told.lets_go(|_| false);
        told.turn = Some(2);
        assert_eq!(says(&mut told, reported, Completed), []);
        assert_eq!(
            says(&mut told, reported, InProgress),
            [(Some(2), true, InProgress)]
        );
        // One announced in the next turn by the id of one that never ended.
        told.turn = Some(3);
        assert_eq!(
            says(&mut told, How::Announced, InProgress),
            [(Some(2), false, Cancelled), (Some(3), true, InProgress)]
        );
        // Given up once, and only what does not go on.
        assert_eq!(told.settle(false, |_| true), []);
        assert_eq!(told.settle(false, |_| false).len(), 1);
        assert_eq!(told.settle(true, |_| false), []);
        // That its agent says so too by now is no news.
        assert_eq!(says(&mut told, reported, Cancelled), []);
    }

    /// ⚠ What was asked for is refused by the last answer about it alone, and
    /// a request about no call by its own.
    #[test]
    fn a_call_is_refused_by_the_last_answer_about_it() {
        let mut told = Told::new("s");
        let diff = json!({"content":[{"type":"diff","path":"/a","newText":"x"}]});
        let mut asks = |id: u64, call: Option<&str>| {
            let request = Permission::read(json!(id), &Value::Null, None);
            let part = |part: &Value| Part::read(part);
            let parts = |of: &Value| part(of).into_iter().collect();
            let said = Said::read(&diff, false, parts, is_whole);
            told.asked(request, call, false, said, Said::default());
        };
        for (id, call) in [(1, Some("t")), (2, Some("t")), (3, None), (4, None)] {
            asks(id, call);
        }
        assert_eq!(told.answered(&json!(3), Some(true)), Some(Vec::new()));
        assert_eq!(told.answered(&json!(4), Some(false)), None);
        assert_eq!(told.answered(&json!(1), Some(true)), None);
        let call = |told: &Told| Arc::clone(told.find(|call| call.id == "t").unwrap());
        assert_eq!(call(&told).would_make().len(), 1);
        assert_eq!(told.answered(&json!(2), Some(true)), Some(Vec::new()));
        assert_eq!(call(&told).would_make().len(), 0);
        // One that was refused is let go of, and one that was allowed is not.
        told.lets_go(|_| false);
        assert!(told.find(|_| true).is_none());
        let request = Permission::read(json!(5), &Value::Null, None);
        told.asked(request, Some("u"), false, Said::default(), Said::default());
        assert_eq!(told.answered(&json!(5), Some(false)), None);
        told.lets_go(|_| false);
        assert!(told.find(|call| call.id == "u").is_some());
    }
}
