//! What a chat tells whoever follows it, an event a line: a test compares a
//! whole conversation by these. Each event is written out in full, but for
//! the chat it is of.

use telmoni::acp::event::{
    AgentEvent, Block, Call, Content, Ending, FileChange, Message, Ongoing, Part, Permission, Plan,
    Source, Usage,
};

/// `event`, of `source`, in a line: whose it is, then what it says.
pub(crate) fn told(source: &Source, event: &AgentEvent) -> String {
    let Source {
        agent,
        session,
        turn,
        thread: _,
    } = source;
    let turn = turn.map_or("-".to_owned(), |turn| turn.to_string());
    format!("{agent} {session} {turn}: {}", said(event))
}

/// What `event` says, in a line.
pub(crate) fn said(event: &AgentEvent) -> String {
    match event {
        AgentEvent::Text(said) => message("text", said),
        AgentEvent::Thinking(said) => message("thought", said),
        AgentEvent::ToolCall(told) => {
            let begins = if told.begins { "call" } else { "call again" };
            format!("{begins} {}", call(&told.call))
        }
        AgentEvent::FileChanges(all) => format!("changes {} {}", all.call, changes(&all.changes)),
        AgentEvent::Plan(told) => plan(told),
        AgentEvent::PermissionRequest(asked) => asks(asked),
        AgentEvent::PermissionEnded(ended) => {
            let how = match &ended.how {
                Ending::Answered(option) => format!("answered {}", option.id),
                Ending::Withdrawn => "withdrawn".to_owned(),
                Ending::Cancelled => "cancelled".to_owned(),
            };
            format!("ends {} {how}", ended.id)
        }
        AgentEvent::Usage(used) => usage(used),
        AgentEvent::Agent(started) => format!(
            "agent {} {:?} {}",
            started.session,
            started.title,
            started.status.name()
        ),
        AgentEvent::Background(all) => {
            let all = all.iter().map(|one| match one {
                Ongoing::Call(id) => format!("call {id}"),
                Ongoing::Terminal(id) => format!("terminal {id}"),
                Ongoing::Agent(session) => format!("agent {session}"),
                Ongoing::Other(kind) => format!("other {kind}"),
            });
            format!("background [{}]", all.collect::<Vec<_>>().join(", "))
        }
        AgentEvent::TurnEnded(Ok(stop)) => format!("end {}", stop.name().unwrap_or("unsaid")),
        AgentEvent::TurnEnded(Err(why)) => match why.code {
            Some(code) => format!("failed {code} {:?}", why.message),
            None => format!("failed {:?}", why.message),
        },
    }
}

fn message(kind: &str, said: &Message) -> String {
    let id = said.id.as_deref().unwrap_or("-");
    let (how, blocks) = match &said.content {
        Content::Chunk(blocks) => ("+", blocks),
        Content::Whole(blocks) => ("=", blocks),
    };
    let blocks: Vec<String> = blocks.iter().map(block).collect();
    format!("{kind} {id} {how} [{}]", blocks.join(", "))
}

fn block(block: &Block) -> String {
    match block {
        Block::Text(text) => format!("{text:?}"),
        Block::Other { kind, uri: None } => kind.clone(),
        Block::Other {
            kind,
            uri: Some(uri),
        } => format!("{kind} {uri}"),
    }
}

/// `call`, each thing that is told of it, and nothing for what is not.
pub(crate) fn call(call: &Call) -> String {
    let kind = format!("{:?}", call.kind).to_lowercase();
    let mut said = format!("{} {} {kind} {:?}", call.id, call.status.name(), call.title);
    if !call.tool.is_empty() {
        said += &format!(" by {:?}", call.tool);
    }
    if let Some(input) = &call.input {
        said += &format!(" with {input}");
    }
    let places = call.locations.iter().map(|at| match at.line {
        Some(line) => format!("{}:{line}", at.path),
        None => at.path.clone(),
    });
    let places: Vec<String> = places.collect();
    if !places.is_empty() {
        said += &format!(" at {}", places.join(", "));
    }
    let shown = call.content.iter().map(|part| match part {
        Part::Block(shown) => block(shown),
        Part::Change(change) => self::change(change),
        Part::Terminal(id) => format!("terminal {id}"),
        Part::Other(kind) => format!("other {kind}"),
    });
    let shown: Vec<String> = shown.collect();
    if !shown.is_empty() {
        said += &format!(" shows [{}]", shown.join(", "));
    }
    let output = call.output();
    if !output.text.is_empty() || output.more > 0 {
        said += &format!(" printed {:?}", output.text);
    }
    if output.more > 0 {
        said += &format!(" and {} more lines", output.more);
    }
    if output.running {
        said += " so far";
    }
    said
}

fn changes(all: &[FileChange]) -> String {
    let all: Vec<String> = all.iter().map(change).collect();
    format!("[{}]", all.join(", "))
}

fn change(change: &FileChange) -> String {
    let mut said = String::new();
    if let Some(operation) = &change.operation {
        said += &format!("{operation:?} ").to_lowercase();
    }
    if let Some(from) = &change.old_path {
        said += &format!("{from} to ");
    }
    said += change.path.as_deref().unwrap_or("a file it did not name");
    match (&change.old_text, &change.new_text) {
        (None, None) => {}
        (None, Some(new)) => said += &format!(" is {new:?}"),
        (Some(old), Some(new)) => said += &format!(" from {old:?} is {new:?}"),
        (Some(old), None) => said += &format!(" from {old:?}"),
    }
    said
}

fn plan(plan: &Plan) -> String {
    match plan {
        Plan::Items { id, entries } => {
            let entries = entries.iter().map(|step| {
                let of = |said: Option<String>| said.unwrap_or("unknown".to_owned());
                let priority = of(step.priority.map(|of| format!("{of:?}")));
                let status = of(step.status.map(|of| format!("{of:?}")));
                format!("{:?} {priority} {status}", step.content)
            });
            let entries: Vec<String> = entries.collect();
            let id = id.as_deref().unwrap_or("-");
            format!("plan {id} [{}]", entries.join(", "))
        }
        Plan::Markdown { id, content, path } => match path {
            Some(path) => format!("plan {id} {content:?} at {path}"),
            None => format!("plan {id} {content:?}"),
        },
        Plan::Removed { id } => format!("plan {id} removed"),
        Plan::Other { id, kind } => format!("plan {id} other {kind}"),
    }
}

fn asks(asked: &Permission) -> String {
    let mut said = format!("asks {} ", asked.id);
    if let Some(by) = &asked.by {
        said += &format!("by {by:?} ");
    }
    for words in [&asked.title, &asked.description].into_iter().flatten() {
        said += &format!("{words:?} ");
    }
    let options = asked.options.iter();
    let options =
        options.map(|option| format!("{} {:?} {:?}", option.id, option.name, option.kind));
    let options: Vec<String> = options.collect();
    said += &format!("of {} or [{}]", call(&asked.call), options.join(", "));
    if let Some(danger) = &asked.danger {
        said += &format!(" can {} in {}", danger.can, danger.folder);
    }
    if !asked.replaces.is_empty() {
        said += &format!(" replaces [{}]", asked.replaces.join(", "));
    }
    said
}

fn usage(used: &Usage) -> String {
    let number = |n: Option<u64>| n.map_or("-".to_owned(), |n| n.to_string());
    match used {
        Usage::Context(context) => {
            let of = format!(
                "context {} of {}",
                number(context.used),
                number(context.size)
            );
            match &context.cost {
                Some(cost) => format!("{of} for {} {}", cost.amount, cost.currency),
                None => of,
            }
        }
        Usage::Tokens(n) => format!(
            "tokens {} in {} out {} cached {}",
            number(n.total),
            n.input,
            n.output,
            n.cached
        ),
        Usage::Limit(limit) => format!(
            "limit {:?} {} resets {}",
            limit.name,
            limit.used.map_or("-".to_owned(), |used| used.to_string()),
            number(limit.resets)
        ),
    }
}
