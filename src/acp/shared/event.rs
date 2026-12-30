//! What happens in a chat, whichever version of the protocol its agents
//! speak: all that a screen, an editor or a test has to know of it, and
//! nothing of how it was sent. ⚠ The contents may be private, and are not to
//! be trusted: paths, commands and an agent's reasons among them.

use std::sync::Arc;

use serde_json::Value;

use super::message::{RpcError, each, text};

pub use super::call::{Block, Call, FileChange, Kind, Location, Operation, Output, Part, Status};

/// Whose an event is. ⚠ The ids in it are known by this alone: another
/// agent's message, call or request can have the same one, and so can that of
/// another of its sessions.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Source {
    /// The chat, by the id it is reopened by.
    pub thread: Arc<str>,
    /// The agent, by the id it was added by.
    pub agent: Arc<str>,
    /// Its session, or that of an agent it started.
    pub session: Arc<str>,
    /// The turn it is part of, by the number of the person's message in the
    /// chat: the one it began in, however late it comes. None for what an
    /// agent does between turns.
    pub turn: Option<usize>,
}

/// What an agent does, or what becomes of what it asked. Each tells how what
/// it is about now stands: a reader puts that in the place of what it held.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    Text(Message),
    Thinking(Message),
    ToolCall(ToolCall),
    FileChanges(FileChanges),
    Plan(Plan),
    PermissionRequest(Permission),
    PermissionEnded(PermissionEnded),
    Usage(Usage),
    /// An agent that this one started: what that does is told as of its own
    /// session.
    Agent(Started),
    /// All that this session has going on beside its turns, where its agent
    /// says: nothing, where that is empty.
    Background(Vec<Ongoing>),
    /// Why the turn ended, or why it failed. ⚠ That an agent has a message is
    /// not the end of its turn.
    TurnEnded(Result<Stop, RpcError>),
}

/// ⚠ A message and a thought can have the same id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: Option<String>,
    pub content: Content,
}

/// The only news that is not whole: the text of a message as it streams.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    /// Comes after what the message has so far.
    Chunk(Vec<Block>),
    /// All of the message, in the place of what it had: empty, it is taken
    /// back.
    Whole(Vec<Block>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    /// Whether this is the first that is told of it. ⚠ An agent can give a
    /// new call the id of one that is over.
    pub begins: bool,
    pub call: Arc<Call>,
}

/// All that a call says it changes in files, by now: nothing, where it did
/// not do what it said. ⚠ What it only asks to do is in the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChanges {
    /// The call's id.
    pub call: String,
    pub changes: Vec<FileChange>,
}

/// One of a session's plans, in the place of what it had by the same id. Said
/// again as it was, it is told once in each turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    Items {
        /// None for the one checklist of an agent that gives its plans none.
        id: Option<String>,
        entries: Vec<Step>,
    },
    Markdown {
        id: String,
        content: String,
        path: Option<String>,
    },
    Removed {
        id: String,
    },
    /// Of a kind this program does not know. ⚠ It takes the place of the one
    /// before all the same.
    Other {
        id: String,
        kind: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub content: String,
    /// None where its agent says one that this program does not know.
    pub priority: Option<Priority>,
    /// ⚠ None the same way: that is no word that it is done.
    pub status: Option<StepStatus>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    High,
    Medium,
    Low,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    InProgress,
    Completed,
    Cancelled,
}

impl Step {
    fn read(entry: &Value) -> Option<Self> {
        Some(Self {
            content: text(entry, "content")?.to_owned(),
            priority: match text(entry, "priority") {
                Some("high") => Some(Priority::High),
                Some("medium") => Some(Priority::Medium),
                Some("low") => Some(Priority::Low),
                _ => None,
            },
            status: match text(entry, "status") {
                Some("pending") => Some(StepStatus::Pending),
                Some("in_progress") => Some(StepStatus::InProgress),
                Some("completed") => Some(StepStatus::Completed),
                Some("cancelled") => Some(StepStatus::Cancelled),
                _ => None,
            },
        })
    }
}

impl Plan {
    /// Whether a step of the plan that `update` tells of cannot be read.
    pub(crate) fn partly(update: &Value) -> bool {
        let entries = update.get("plan").unwrap_or(update).get("entries");
        let entries = entries.and_then(Value::as_array);
        entries.is_some_and(|all| all.iter().any(|entry| Step::read(entry).is_none()))
    }

    /// The one `update` tells of; none where it is not whole.
    pub(crate) fn read(update: &Value) -> Option<Self> {
        let steps = |of: &Value| each(&of["entries"], Step::read);
        let kind = text(update, "sessionUpdate")?;
        if kind == "plan" {
            return Some(Self::Items {
                id: None,
                entries: steps(update)?,
            });
        }
        if kind == "plan_removed" {
            return Some(Self::Removed {
                id: text(update, "planId")?.to_owned(),
            });
        }
        let plan = update.get("plan").filter(|_| kind == "plan_update")?;
        let id = text(plan, "planId")?.to_owned();
        Some(match text(plan, "type")? {
            "items" => Self::Items {
                id: Some(id),
                entries: steps(plan)?,
            },
            "markdown" => Self::Markdown {
                id,
                content: text(plan, "content")?.to_owned(),
                path: text(plan, "path").map(str::to_owned),
            },
            kind => Self::Other {
                id,
                kind: kind.to_owned(),
            },
        })
    }
}

/// A request that is put to the person: only what the chat asks them is told,
/// and all of what they are asked. ⚠ Told again by the same id, it asks for
/// something else by now, or has other answers: an answer to what it was is
/// none. Its `options` are the answers there are, in the order a person
/// counts them from one: a terminal draws these and no others. ⚠ Each is told
/// as it comes, and they are asked one at a time, the oldest first: an answer
/// is for the oldest that has not ended. Whoever answers from these events
/// sends a line with the moment it was read, which answers only what stood by
/// then; a line with no such moment answers whatever is asked when its turn
/// comes.
#[derive(Clone, Debug, PartialEq)]
pub struct Permission {
    /// By which its end is told.
    pub id: Value,
    /// What it asks to do, with all that is known of that. ⚠ Where it asks to
    /// run a command, that is what this one runs, whatever the call of this id
    /// says of itself.
    pub call: Arc<Call>,
    /// The name of the agent that asks, or nothing, where that is one its
    /// agent has started.
    pub by: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    /// The answers there are to pick from, each by its number, from one. ⚠
    /// Whoever shows them shows these, in this order, and no other: its agent
    /// may have offered more.
    pub options: Vec<PermissionOption>,
    /// What it can destroy, where it is known to. ⚠ No number alone allows it
    /// then: a yes in full does.
    pub danger: Option<Danger>,
    /// The files it says are new that are there already, each on one line: it
    /// replaces all they hold, and its agent has not said so.
    pub replaces: Vec<String>,
}

impl Permission {
    /// What `params`, of the request `id`, say of it, but for what they are
    /// about: its answers are all that its agent offers, and nothing is known
    /// yet of what it can destroy. `by` is as it is here.
    pub(crate) fn read(id: Value, params: &Value, by: Option<String>) -> Self {
        let said = |key| text(params, key).map(str::to_owned);
        Self {
            id,
            call: Arc::default(),
            by,
            title: said("title"),
            description: said("description"),
            options: PermissionOption::offered(params),
            danger: None,
            replaces: Vec::new(),
        }
    }
}

/// What a call can destroy, and the folder it would do that in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Danger {
    /// What it can do, behind "can".
    pub can: &'static str,
    /// On one line.
    pub folder: String,
}

/// One answer a person can choose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionOption {
    pub id: String,
    pub name: String,
    pub kind: OptionKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    /// One this program does not know, in its agent's word.
    Other(String),
}

impl OptionKind {
    fn read(said: &str) -> Self {
        match said {
            "allow_once" => Self::AllowOnce,
            "allow_always" => Self::AllowAlways,
            "reject_once" => Self::RejectOnce,
            "reject_always" => Self::RejectAlways,
            other => Self::Other(other.to_owned()),
        }
    }

    /// Whether it is a yes. ⚠ One this program does not know never is.
    #[must_use]
    pub fn allows(&self) -> bool {
        matches!(self, Self::AllowOnce | Self::AllowAlways)
    }

    /// Whether it is a no. ⚠ One this program does not know is none either:
    /// what becomes of the call is for its agent to say.
    #[must_use]
    pub fn refuses(&self) -> bool {
        matches!(self, Self::RejectOnce | Self::RejectAlways)
    }
}

impl PermissionOption {
    /// Those that `params`, of a request, offer. ⚠ One without an id could
    /// not be told to the agent: it is no answer, and has no number.
    pub(crate) fn offered(params: &Value) -> Vec<Self> {
        let offered = params["options"].as_array().into_iter().flatten();
        offered
            .filter_map(|option| {
                Some(Self {
                    id: text(option, "optionId")?.to_owned(),
                    name: text(option, "name").unwrap_or("?").to_owned(),
                    kind: OptionKind::read(text(option, "kind").unwrap_or_default()),
                })
            })
            .collect()
    }
}

/// The end of a request that was put to the person: what asks it goes.
#[derive(Clone, Debug, PartialEq)]
pub struct PermissionEnded {
    pub id: Value,
    pub how: Ending,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    /// The person chose this.
    Answered(PermissionOption),
    /// Its agent took it back.
    Withdrawn,
    /// Its turn was stopped or ended first, or nobody is left to answer.
    Cancelled,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Usage {
    /// The session's context, and what it has cost, as last told.
    Context(Context),
    /// One more model call, or all of the turn's where the agent tells only
    /// that.
    Tokens(Tokens),
    /// The limit of the plan the agent works on. ⚠ Told each time the agent
    /// says so, also as it was: one said long ago is worth less.
    Limit(Limit),
}

/// What an agent has yet to tell, or has taken back, is none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    /// The tokens in it, and how many it can hold.
    pub used: Option<u64>,
    pub size: Option<u64>,
    /// What the session has cost so far.
    pub cost: Option<Cost>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cost {
    pub amount: f64,
    /// `USD`, or a unit of the agent's own.
    pub currency: String,
}

impl Context {
    /// Takes what `update` says of it: whether anything changed. What that
    /// leaves out stays, what is null is taken back, and what is anything
    /// else than the protocol has there was not said.
    pub(crate) fn hear(&mut self, update: &Value) -> bool {
        fn put<T: PartialEq>(
            field: &mut Option<T>,
            said: Option<&Value>,
            read: impl Fn(&Value) -> Option<T>,
        ) -> bool {
            let now = match said {
                None => return false,
                Some(Value::Null) => None,
                Some(value) => match read(value) {
                    None => return false,
                    now => now,
                },
            };
            let news = *field != now;
            *field = now;
            news
        }
        let mut news = put(&mut self.used, update.get("used"), Value::as_u64);
        news |= put(&mut self.size, update.get("size"), Value::as_u64);
        news |= put(&mut self.cost, update.get("cost"), |cost| {
            Some(Cost {
                amount: cost.get("amount")?.as_f64()?,
                currency: text(cost, "currency")?.to_owned(),
            })
        });
        news
    }
}

/// How much of a plan's limit is used.
#[derive(Clone, Debug, PartialEq)]
pub struct Limit {
    /// Which limit, in the agent's words.
    pub name: String,
    /// From 0 to 1.
    pub used: Option<f64>,
    /// When it resets, in seconds since 1970.
    pub resets: Option<u64>,
    /// Whether it had the agent refused what it asked for.
    pub refused: bool,
}

impl Limit {
    /// The one a `usage_update` tells of. ⚠ The protocol has no place for a
    /// plan's limit: Claude Code's adapter says, under a key of its own.
    pub(crate) fn read(update: &Value) -> Option<Self> {
        let limit = update.get("_meta")?.get("_claude/rateLimit")?;
        let name = text(limit, "rateLimitType")?;
        let window = limit.get("unifiedWindows").and_then(|all| all.get(name));
        // Beside the limit's name where it tells of no others.
        let said = |key| window.and_then(|window| window.get(key)).or(limit.get(key));
        Some(Self {
            name: name.replace('_', " "),
            used: said("utilization").and_then(Value::as_f64),
            resets: said("resetsAt").and_then(Value::as_u64),
            refused: text(limit, "status") == Some("rejected"),
        })
    }
}

/// Input excludes cached tokens. Some agents omit the total.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    pub total: Option<u64>,
    pub input: u64,
    pub output: u64,
    pub cached: u64,
}

impl Tokens {
    /// Per-call input includes cache hits and writes. The older turn total
    /// already counts them separately.
    pub(crate) fn of_call(usage: &Value) -> Option<Self> {
        let mut tokens = Self::read(usage)?;
        tokens.input = tokens.input.saturating_sub(tokens.cached);
        Some(tokens)
    }

    pub(crate) fn read(usage: &Value) -> Option<Self> {
        let [total, input, output, read, written] = [
            "totalTokens",
            "inputTokens",
            "outputTokens",
            "cachedReadTokens",
            "cachedWriteTokens",
        ]
        .map(|key| usage[key].as_u64());
        if [total, input, output, read, written]
            .iter()
            .all(Option::is_none)
        {
            return None;
        }
        Some(Self {
            total,
            input: input.unwrap_or_default(),
            output: output.unwrap_or_default(),
            cached: read
                .unwrap_or_default()
                .saturating_add(written.unwrap_or_default()),
        })
    }

    pub(crate) fn add(&mut self, more: Self) {
        if let Some(total) = more.total {
            self.total = Some(self.total.unwrap_or_default().saturating_add(total));
        }
        self.input = self.input.saturating_add(more.input);
        self.output = self.output.saturating_add(more.output);
        self.cached = self.cached.saturating_add(more.cached);
    }
}

/// An agent that one of the chat's has started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Started {
    /// The session it works in.
    pub session: Arc<str>,
    /// The name it was given, or nothing.
    pub title: String,
    pub status: Status,
}

/// What goes on beside a session's turns, by its id there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ongoing {
    Call(String),
    Terminal(String),
    /// An agent it started, by that one's session.
    Agent(String),
    /// Of a kind this program does not know. ⚠ It goes on all the same.
    Other(String),
}

/// Why a turn ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The agent has finished.
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    /// One this program does not know, in its agent's word.
    Other(String),
    /// Its agent rests, and did not say why.
    Unsaid,
}

impl Stop {
    pub(crate) fn read(said: &str) -> Self {
        match said {
            "end_turn" => Self::EndTurn,
            "max_tokens" => Self::MaxTokens,
            "max_turn_requests" => Self::MaxTurnRequests,
            "refusal" => Self::Refusal,
            "cancelled" => Self::Cancelled,
            other => Self::Other(other.to_owned()),
        }
    }

    /// The agent's word for it, where it gave one.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        Some(match self {
            Self::EndTurn => "end_turn",
            Self::MaxTokens => "max_tokens",
            Self::MaxTurnRequests => "max_turn_requests",
            Self::Refusal => "refusal",
            Self::Cancelled => "cancelled",
            Self::Other(said) => said,
            Self::Unsaid => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn plans_keep_their_identity_when_replaced_emptied_or_removed() {
        let entries = json!([
            {"content":"test","priority":"high","status":"in_progress"},
            // ⚠ A word for its state that is not known is no word that it is
            // done, and a step that says nothing is none.
            {"content":"later","priority":"_soon","status":"_done"},
            {"priority":"low","status":"pending"},
        ]);
        let step = |content: &str, priority, status| Step {
            content: content.to_owned(),
            priority,
            status,
        };
        let steps = vec![
            step("test", Some(Priority::High), Some(StepStatus::InProgress)),
            step("later", None, None),
        ];
        let items = |id: Option<&str>, entries: &[Step]| {
            Some(Plan::Items {
                id: id.map(str::to_owned),
                entries: entries.to_vec(),
            })
        };
        let single = json!({"sessionUpdate":"plan","entries":entries});
        assert_eq!(Plan::read(&single), items(None, &steps));
        let named = |plan: Value| json!({"sessionUpdate":"plan_update","plan":plan});
        let list = named(json!({"type":"items","planId":"a","entries":entries}));
        assert_eq!(Plan::read(&list), items(Some("a"), &steps));
        let empty = named(json!({"type":"items","planId":"a","entries":[]}));
        assert_eq!(Plan::read(&empty), items(Some("a"), &[]));
        let markdown =
            named(json!({"type":"markdown","planId":"b","content":"# Test","path":"/plan.md"}));
        assert_eq!(
            Plan::read(&markdown),
            Some(Plan::Markdown {
                id: "b".to_owned(),
                content: "# Test".to_owned(),
                path: Some("/plan.md".to_owned()),
            })
        );
        let other = named(json!({"type":"_future","planId":"b"}));
        assert_eq!(
            Plan::read(&other),
            Some(Plan::Other {
                id: "b".to_owned(),
                kind: "_future".to_owned(),
            })
        );
        let removed = json!({"sessionUpdate":"plan_removed","planId":"b"});
        assert_eq!(
            Plan::read(&removed),
            Some(Plan::Removed { id: "b".to_owned() })
        );
        for invalid in [
            json!({"sessionUpdate":"plan_removed"}),
            json!({"sessionUpdate":"plan","entries":false}),
            named(json!({"type":"items","entries":[]})),
            named(json!({"type":"markdown","planId":"a"})),
            json!({"sessionUpdate":"_future"}),
        ] {
            assert_eq!(Plan::read(&invalid), None);
        }
    }

    /// What is left out stays, what is null is taken back, and what is not as
    /// the protocol has it was not said.
    #[test]
    fn what_a_session_uses_is_news_only_where_it_changes() {
        let mut held = Context::default();
        let cost = |amount| json!({"amount":amount,"currency":"USD"});
        for (update, news, used, size, spent) in [
            (json!({}), false, None, None, None),
            (json!({"used":5,"size":10}), true, Some(5), Some(10), None),
            (json!({"used":5,"size":10}), false, Some(5), Some(10), None),
            (
                json!({"cost":cost(0.5)}),
                true,
                Some(5),
                Some(10),
                Some(0.5),
            ),
            (
                json!({"used":"6","size":-1,"cost":{"amount":1}}),
                false,
                Some(5),
                Some(10),
                Some(0.5),
            ),
            (json!({"used":7,"cost":null}), true, Some(7), Some(10), None),
        ] {
            assert_eq!(held.hear(&update), news, "{update}");
            let now = (held.used, held.size, held.cost.as_ref().map(|c| c.amount));
            assert_eq!(now, (used, size, spent), "{update}");
        }
    }

    #[test]
    fn only_a_known_yes_is_one() {
        for (said, allows) in [
            ("allow_once", true),
            ("allow_always", true),
            ("reject_once", false),
            ("reject_always", false),
            ("allow", false),
            ("_allow_for_this_folder", false),
            ("", false),
        ] {
            assert_eq!(OptionKind::read(said).allows(), allows, "{said}");
        }
    }
}
