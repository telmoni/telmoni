//! What happens in a chat, whichever version its agent speaks. Events borrow
//! the agent's words for the duration of the call that reports them.

use serde_json::Value;

use super::message::{RpcError, text};

/// What the agent reported, before terminal formatting. The contents may be
/// private and are untrusted, including paths, commands and error messages.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AgentEvent<'a> {
    Text(Message<'a>),
    Thinking(Message<'a>),
    ToolCall(ToolCall<'a>),
    FileChange(FileChange<'a>),
    Plan(Plan<'a>),
    PermissionRequest(Permission<'a>),
    Usage(Usage<'a>),
    /// The stop reason, or why the turn failed. Acknowledging a prompt alone
    /// does not end a turn.
    TurnEnded(Result<&'a str, &'a RpcError>),
}

/// A message and a thought can have the same id.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Message<'a> {
    pub id: Option<&'a str>,
    pub content: Content<'a>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Content<'a> {
    /// Append one ACP content block.
    Chunk(&'a Value),
    /// Replace all blocks, including any already sent in chunks.
    Whole(&'a [Value]),
}

/// An announcement or an update. The fields have the same shape for both
/// versions, including the per-file diffs in `content`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToolCall<'a> {
    /// ⚠ v1's word that a call begins, which makes it new under whatever
    /// id. v2 has none: a call of a v2 agent's is new by its id alone.
    pub announced: bool,
    pub fields: &'a Value,
}

/// One part of a tool's reported diff. A report can be revised or withdrawn
/// and does not establish that the file changed on disk. A report that says
/// only that the call is done confirms what a permission request proposed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileChange<'a> {
    pub call_id: Option<&'a str>,
    pub path: &'a str,
    pub old_path: Option<&'a str>,
    pub operation: Option<&'a str>,
    pub old_text: Option<&'a str>,
    pub new_text: Option<&'a str>,
}

impl<'a> ToolCall<'a> {
    pub fn id(self) -> Option<&'a str> {
        text(self.fields, "toolCallId")
    }

    pub fn status(self) -> Option<&'a str> {
        text(self.fields, "status")
    }

    pub(crate) fn failed(self) -> bool {
        matches!(self.status(), Some("failed" | "cancelled"))
    }

    /// Each report with content gives the whole current set of changes.
    pub fn changes(self) -> impl Iterator<Item = FileChange<'a>> {
        let call_id = self.id();
        self.fields["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|part| text(part, "type") == Some("diff"))
            .filter_map(move |part| {
                Some(FileChange {
                    call_id,
                    path: text(part, "path")?,
                    old_path: text(part, "oldPath"),
                    operation: text(part, "operation"),
                    old_text: text(part, "oldText"),
                    new_text: text(part, "newText"),
                })
            })
    }
}

/// Each update replaces one plan. A session can also have a single unnamed
/// checklist. A Markdown plan carries its text even when it names a file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Plan<'a> {
    Items {
        id: Option<&'a str>,
        entries: &'a [Value],
    },
    Markdown {
        id: &'a str,
        content: &'a str,
        path: Option<&'a str>,
    },
    Removed {
        id: &'a str,
    },
    /// Even a format the client cannot show supersedes the previous plan.
    Other {
        id: &'a str,
        plan: &'a Value,
    },
}

/// Only a request the chat can put to the person. The call describes what
/// is proposed. A proposal alone produces no file change events.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Permission<'a> {
    pub id: &'a Value,
    pub call: ToolCall<'a>,
    pub by: Option<&'a str>,
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    options: &'a [Value],
}

/// One answer the person can choose, in the order offered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PermissionOption<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub kind: &'a str,
}

impl<'a> Permission<'a> {
    /// An option without an id cannot be returned to the agent and has no number.
    pub fn options(self) -> impl Iterator<Item = PermissionOption<'a>> {
        self.options.iter().filter_map(|option| {
            Some(PermissionOption {
                id: text(option, "optionId")?,
                name: text(option, "name").unwrap_or("?"),
                kind: text(option, "kind").unwrap_or_default(),
            })
        })
    }

    pub(crate) fn new(
        id: &'a Value,
        params: &'a Value,
        call: &'a Value,
        by: Option<&'a str>,
    ) -> Self {
        Self {
            id,
            call: ToolCall {
                announced: false,
                fields: call,
            },
            by,
            title: text(params, "title"),
            description: text(params, "description"),
            options: params["options"].as_array().map_or(&[], Vec::as_slice),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Usage<'a> {
    /// Context size, occupancy and cost. Omitted fields keep their values.
    Context(&'a Value),
    /// One model call, or the turn total if the agent only reports that.
    Tokens(Tokens),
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

impl<'a> AgentEvent<'a> {
    /// Read a session update after the session has selected its own messages
    /// and translated its calls. Session controls are handled separately.
    pub(crate) fn update(update: &'a Value) -> Option<Self> {
        let kind = text(update, "sessionUpdate")?;
        Some(match kind {
            "agent_message_chunk" | "agent_message" | "agent_thought_chunk" | "agent_thought" => {
                let content = match update.get("content")? {
                    Value::Array(blocks) => Content::Whole(blocks),
                    Value::Null if !kind.ends_with("_chunk") => Content::Whole(&[]),
                    block @ Value::Object(_) => Content::Chunk(block),
                    _ => return None,
                };
                let message = Message {
                    id: text(update, "messageId"),
                    content,
                };
                match kind {
                    "agent_message_chunk" | "agent_message" => Self::Text(message),
                    _ => Self::Thinking(message),
                }
            }
            "tool_call" | "tool_call_update" => Self::ToolCall(ToolCall {
                announced: kind == "tool_call",
                fields: update,
            }),
            "plan" => Self::Plan(Plan::Items {
                id: None,
                entries: update["entries"].as_array()?,
            }),
            "plan_update" => {
                let plan = &update["plan"];
                let id = text(plan, "planId")?;
                Self::Plan(match text(plan, "type")? {
                    "items" => Plan::Items {
                        id: Some(id),
                        entries: plan["entries"].as_array()?,
                    },
                    "markdown" => Plan::Markdown {
                        id,
                        content: text(plan, "content")?,
                        path: text(plan, "path"),
                    },
                    _ => Plan::Other { id, plan },
                })
            }
            "plan_removed" => Self::Plan(Plan::Removed {
                id: text(update, "planId")?,
            }),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_same_id_can_carry_an_answer_and_a_thought() {
        let words = json!({"type":"text","text":"one"});
        for kind in ["agent_message", "agent_thought"] {
            let event = |message| match kind {
                "agent_message" => AgentEvent::Text(message),
                _ => AgentEvent::Thinking(message),
            };
            let chunk =
                json!({"sessionUpdate":format!("{kind}_chunk"),"messageId":"1","content":words});
            assert_eq!(
                AgentEvent::update(&chunk),
                Some(event(Message {
                    id: Some("1"),
                    content: Content::Chunk(&words),
                }))
            );
            let mut whole = json!({"sessionUpdate":kind,"messageId":"1"});
            assert_eq!(AgentEvent::update(&whole), None);
            whole["content"] = json!([words]);
            assert_eq!(
                AgentEvent::update(&whole),
                Some(event(Message {
                    id: Some("1"),
                    content: Content::Whole(std::slice::from_ref(&words)),
                }))
            );
            whole["content"] = Value::Null;
            assert_eq!(
                AgentEvent::update(&whole),
                Some(event(Message {
                    id: Some("1"),
                    content: Content::Whole(&[]),
                }))
            );
        }
    }

    #[test]
    fn plans_keep_their_identity_when_replaced_emptied_or_removed() {
        let entries = json!([{"content":"test","priority":"high","status":"in_progress"}]);
        let items = |id| {
            AgentEvent::Plan(Plan::Items {
                id,
                entries: entries.as_array().unwrap(),
            })
        };
        let single = json!({"sessionUpdate":"plan","entries":entries});
        assert_eq!(AgentEvent::update(&single), Some(items(None)));
        let named = |plan: Value| json!({"sessionUpdate":"plan_update","plan":plan});
        let list = named(json!({"type":"items","planId":"a","entries":entries}));
        assert_eq!(AgentEvent::update(&list), Some(items(Some("a"))));
        let empty = named(json!({"type":"items","planId":"a","entries":[]}));
        assert_eq!(
            AgentEvent::update(&empty),
            Some(AgentEvent::Plan(Plan::Items {
                id: Some("a"),
                entries: &[]
            }))
        );
        let markdown =
            named(json!({"type":"markdown","planId":"b","content":"# Test","path":"/plan.md"}));
        assert_eq!(
            AgentEvent::update(&markdown),
            Some(AgentEvent::Plan(Plan::Markdown {
                id: "b",
                content: "# Test",
                path: Some("/plan.md"),
            }))
        );
        let other = named(json!({"type":"_future","planId":"b"}));
        assert_eq!(
            AgentEvent::update(&other),
            Some(AgentEvent::Plan(Plan::Other {
                id: "b",
                plan: &other["plan"],
            }))
        );
        let removed = json!({"sessionUpdate":"plan_removed","planId":"b"});
        assert_eq!(
            AgentEvent::update(&removed),
            Some(AgentEvent::Plan(Plan::Removed { id: "b" }))
        );
        for invalid in [
            json!({"sessionUpdate":"plan_removed"}),
            json!({"sessionUpdate":"plan","entries":false}),
            named(json!({"type":"items","entries":[]})),
            named(json!({"type":"markdown","planId":"a"})),
            json!({"sessionUpdate":"_future"}),
        ] {
            assert_eq!(AgentEvent::update(&invalid), None);
        }
    }

    #[test]
    fn a_call_reports_each_diff_that_names_a_file() {
        let fields = json!({"toolCallId":"t","content":[
            {"type":"diff","path":"/a","oldText":"1","newText":"2"},
            {"type":"diff","path":"/new","oldText":null,"newText":"x"},
            {"type":"diff","path":"/to","oldPath":"/from","operation":"move"},
            {"type":"diff","operation":"_custom"},
            {"type":"content","content":{"type":"text","text":"/not/a/diff"}},
        ]});
        let call = ToolCall {
            announced: false,
            fields: &fields,
        };
        let change = FileChange {
            call_id: Some("t"),
            path: "",
            old_path: None,
            operation: None,
            old_text: None,
            new_text: None,
        };
        assert_eq!(
            call.changes().collect::<Vec<_>>(),
            [
                FileChange {
                    path: "/a",
                    old_text: Some("1"),
                    new_text: Some("2"),
                    ..change
                },
                FileChange {
                    path: "/new",
                    new_text: Some("x"),
                    ..change
                },
                FileChange {
                    path: "/to",
                    old_path: Some("/from"),
                    operation: Some("move"),
                    ..change
                },
            ]
        );
        // Content that is no list holds none.
        let odd = json!({"toolCallId":"t","content":"/a"});
        let call = ToolCall {
            announced: false,
            fields: &odd,
        };
        assert_eq!(call.changes().count(), 0);
    }
}
