//! Tool calls as upserts, and the output of the agent's terminals, kept
//! within a bound until the turn ends.

use std::collections::HashMap;
use std::path::Path;

use agent_client_protocol::v2::schema;
use serde_json::Value;

use super::patch::changes;
use super::{Heard, same};
use crate::acp::{Incoming, Sink, protocol};

/// Only a bounded preview is retained until this foreground turn ends.
const OUTPUT_BYTES: usize = 64 * 1024;

const TERMINALS: usize = 64;

#[derive(Default)]
pub(super) struct Output {
    bytes: Vec<u8>,
    truncated: bool,
}

impl Output {
    fn text(&self) -> String {
        let mut text = String::from_utf8_lossy(&self.bytes).into_owned();
        if self.truncated {
            text.push_str("\n(remaining terminal output omitted)");
        }
        text
    }
}

/// The first version has no terminal of the agent's own: a late change to its output rides under this key.
pub(crate) const TERMINAL_CHANGE: &str = "telmoni.dev/terminal-output-change";

fn tool_done(call: &schema::ToolCallUpdate) -> bool {
    matches!(
        call.status.value(),
        Some(
            schema::ToolCallStatus::Completed
                | schema::ToolCallStatus::Failed
                | schema::ToolCallStatus::Cancelled
        )
    )
}

fn terminal_text(outputs: &HashMap<schema::TerminalId, Output>, id: &schema::TerminalId) -> String {
    match outputs.get(id) {
        Some(output) => output.text(),
        None if outputs.len() >= TERMINALS => "(terminal output omitted)".to_owned(),
        None => String::new(),
    }
}

pub(super) fn tool_content(
    call: &schema::ToolCallUpdate,
    outputs: &HashMap<schema::TerminalId, Output>,
    cwd: &Path,
) -> Vec<protocol::ToolCallContent> {
    let mut parts = Vec::new();
    for part in call.content.value().into_iter().flatten() {
        match part {
            schema::ToolCallContent::Diff(diff) => parts.extend(changes(diff, cwd)),
            // A v2 terminal belongs to the agent; a v1 terminal ID would name one in the editor.
            schema::ToolCallContent::Terminal(terminal) => {
                let text = if tool_done(call) {
                    terminal_text(outputs, &terminal.terminal_id)
                } else {
                    String::new()
                };
                parts.push(protocol::ToolCallContent::from(text));
            }
            part => parts.extend(same::<_, protocol::ToolCallContent>(part)),
        }
    }
    parts
}

/// Reserve the prefix for permission subjects that have no worker tool ID.
pub(super) fn tool_id(id: &schema::ToolCallId) -> protocol::ToolCallId {
    if id.0.starts_with("telmoni:") {
        protocol::ToolCallId::new(format!("telmoni:{}", id.0))
    } else {
        protocol::ToolCallId::new(id.0.clone())
    }
}

pub(super) fn call_fields(call: &schema::ToolCallUpdate) -> protocol::ToolCallUpdate {
    let mut fields = protocol::ToolCallUpdateFields::new();
    fields.title = call
        .title
        .as_opt_ref()
        .map(|s| s.cloned().unwrap_or_default());
    fields.name = call
        .name
        .as_opt_ref()
        .map(|s| s.cloned().unwrap_or_default());
    fields.kind = call
        .kind
        .as_opt_ref()
        .map(|kind| kind.and_then(same).unwrap_or_default());
    fields.status = call.status.as_opt_ref().map(|status| match status {
        None => protocol::ToolCallStatus::Pending,
        Some(schema::ToolCallStatus::Cancelled) => protocol::ToolCallStatus::Failed,
        Some(status) => same(status).unwrap_or(protocol::ToolCallStatus::InProgress),
    });
    fields.raw_input = call
        .raw_input
        .as_opt_ref()
        .map(|value| value.cloned().unwrap_or(Value::Null));
    fields.raw_output = call
        .raw_output
        .as_opt_ref()
        .map(|value| value.cloned().unwrap_or(Value::Null));
    fields.locations = call
        .locations
        .as_opt_ref()
        .map(|locations| locations.and_then(same).unwrap_or_default());
    protocol::ToolCallUpdate::new(tool_id(&call.tool_call_id), fields)
}

/// Validates the entire standard base64 string, retaining one byte beyond the preview to detect truncation.
fn decoded(text: &str) -> Option<Vec<u8>> {
    let data = text.trim_end_matches('=');
    let padding = text.len() - data.len();
    if data.len() % 4 == 1 || padding > 2 || (padding != 0 && !text.len().is_multiple_of(4)) {
        return None;
    }
    let mut bytes = Vec::with_capacity((data.len() / 4 * 3).min(OUTPUT_BYTES + 1));
    let (mut held, mut bits) = (0u16, 0u8);
    for byte in data.bytes() {
        let six = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        held = (held << 6) | u16::from(six);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            if bytes.len() <= OUTPUT_BYTES {
                bytes.push(u8::try_from(held >> bits).ok()?);
            }
            held &= (1 << bits) - 1;
        }
    }
    (held == 0).then_some(bytes)
}

impl Heard {
    /// A terminal can outlive its preview or appear in a tool before sending output.
    pub(super) fn old_terminal(&mut self, id: &schema::TerminalId) -> bool {
        let turn = self.turn.as_ref().map(|turn| turn.id);
        *self.terminal_turns.entry(id.clone()).or_insert(turn) != turn
    }

    fn printed(&mut self, id: schema::TerminalId, data: &str, more: bool) {
        if self.terminals.len() >= TERMINALS && !self.terminals.contains_key(&id) {
            return;
        }
        let Some(bytes) = decoded(data) else { return };
        let output = self.terminals.entry(id).or_default();
        if !more {
            output.bytes.clear();
            output.truncated = false;
        }
        let left = OUTPUT_BYTES.saturating_sub(output.bytes.len());
        output.truncated |= bytes.len() > left;
        output.bytes.extend(bytes.into_iter().take(left));
    }

    /// Editors replace the full content array; a terminal screen can only append a correction.
    pub(super) fn terminal(
        &mut self,
        id: schema::TerminalId,
        data: Option<(&str, bool)>,
        sink: &Sink,
    ) {
        let calls: Vec<_> = self.tools.values().filter(|call| {
            tool_done(call) && call.content.value().into_iter().flatten().any(|part|
                matches!(part, schema::ToolCallContent::Terminal(terminal) if terminal.terminal_id == id)
            )
        }).map(|call| call.tool_call_id.clone()).collect();
        let before = (!calls.is_empty()).then(|| terminal_text(&self.terminals, &id));
        if let Some((data, append)) = data {
            self.printed(id.clone(), data, append);
        } else {
            self.terminals.remove(&id);
        }
        let Some(before) = before else { return };
        let after = terminal_text(&self.terminals, &id);
        if before == after {
            return;
        }
        let preview = match after.strip_prefix(&before) {
            Some(more) => more.to_owned(),
            None if after.is_empty() => "(terminal output cleared)".to_owned(),
            None => format!("(terminal output replaced)\n{after}"),
        };
        let mut meta = protocol::Meta::new();
        meta.insert(TERMINAL_CHANGE.into(), Value::String(preview));
        self.tool_break();
        for call in calls.iter().filter_map(|id| self.tools.get(id)) {
            let parts = tool_content(call, &self.terminals, &self.cwd);
            let fields = protocol::ToolCallUpdateFields::new().content(parts);
            let update = protocol::ToolCallUpdate::new(tool_id(&call.tool_call_id), fields)
                .meta(meta.clone());
            sink(Incoming::Update(Box::new(
                protocol::SessionUpdate::ToolCallUpdate(update),
            )));
        }
    }

    pub(super) fn append(
        &mut self,
        chunk: schema::ToolCallContentChunk,
    ) -> Option<protocol::SessionUpdate> {
        let mut parts = self
            .tools
            .get_mut(&chunk.tool_call_id)
            .and_then(|call| std::mem::take(&mut call.content).take())
            .unwrap_or_default();
        parts.push(chunk.content);
        self.tool(schema::ToolCallUpdate::new(chunk.tool_call_id).content(parts))
    }

    pub(super) fn tool(
        &mut self,
        patch: schema::ToolCallUpdate,
    ) -> Option<protocol::SessionUpdate> {
        for part in patch.content.value().into_iter().flatten() {
            if let schema::ToolCallContent::Terminal(terminal) = part {
                self.old_terminal(&terminal.terminal_id);
            }
        }
        let id = patch.tool_call_id.clone();
        let first = !self.tools.contains_key(&id);
        let changed_content = !patch.content.is_undefined();
        let stored = self
            .tools
            .entry(id.clone())
            .or_insert_with(|| schema::ToolCallUpdate::new(id));
        let mut update = call_fields(&patch);
        stored.apply_update(patch);
        if changed_content || (update.fields.status.is_some() && tool_done(stored)) {
            update.fields.content = Some(tool_content(stored, &self.terminals, &self.cwd));
        }
        let event = if first {
            update.fields.title.get_or_insert_with(String::new);
            protocol::SessionUpdate::ToolCall(protocol::ToolCall::try_from(update).ok()?)
        } else {
            protocol::SessionUpdate::ToolCallUpdate(update)
        };
        self.tool_break();
        Some(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A terminal's output is base64, padded or not; what is not is no output.
    #[test]
    fn a_terminals_output_is_decoded() {
        assert_eq!(decoded("aGVsbG8NCg==").as_deref(), Some(&b"hello\r\n"[..]));
        assert_eq!(decoded("aGVsbG8").as_deref(), Some(&b"hello"[..]));
        assert_eq!(decoded("").as_deref(), Some(&b""[..]));
        for invalid in ["not base64!", "A", "Z=g=", "Zh==", "Zg===", "=g==", "///="] {
            assert_eq!(decoded(invalid), None, "{invalid}");
        }
    }

    /// Tool creation, content chunks and multiple terminal references project complete, ordered v1 content.
    #[test]
    fn a_tool_can_link_multiple_terminals_when_it_finishes() {
        let mut heard = Heard::default();
        let id = schema::ToolCallId::new("t");
        let one = schema::TerminalId::new("one");
        let two = schema::TerminalId::new("two");
        heard.printed(one.clone(), "WA==", false);
        heard.printed(one.clone(), "QQ==", false);
        heard.printed(one.clone(), "QQ!=", false);
        heard.printed(one.clone(), "Qg==", true);
        heard.printed(two.clone(), "Qw==", true);
        assert!(matches!(
            heard.append(schema::ToolCallContentChunk::new(id.clone(), "intro")),
            Some(protocol::SessionUpdate::ToolCall(_))
        ));
        let content = vec![
            schema::ToolCallContent::Terminal(schema::Terminal::new(two)),
            schema::ToolCallContent::Terminal(schema::Terminal::new(one)),
        ];
        let update = schema::ToolCallUpdate::new(id)
            .content(content)
            .status(schema::ToolCallStatus::Completed);
        let Some(protocol::SessionUpdate::ToolCallUpdate(call)) = heard.tool(update) else {
            panic!("missing update")
        };
        assert_eq!(
            call.fields.content.unwrap(),
            vec![
                protocol::ToolCallContent::from("C"),
                protocol::ToolCallContent::from("AB")
            ]
        );
    }

    /// A snapshot starts over at the output limit, and excess terminal IDs consume no storage.
    #[test]
    fn terminal_output_has_a_bound_and_recovers_on_replacement() {
        let mut heard = Heard::default();
        let one = schema::TerminalId::new("one");
        heard.printed(one.clone(), &"QUFB".repeat(OUTPUT_BYTES / 3 + 2), false);
        let output = heard.terminals.get(&one).unwrap();
        assert_eq!(output.bytes.len(), OUTPUT_BYTES);
        assert!(output.truncated);
        heard.printed(one.clone(), "Qg", false);
        assert_eq!(heard.terminals.get(&one).unwrap().text(), "B");
        for i in 0..TERMINALS {
            heard.printed(schema::TerminalId::new(i.to_string()), "QQ", true);
        }
        assert_eq!(heard.terminals.len(), TERMINALS);
    }
}
