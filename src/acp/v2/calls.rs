//! The tool calls and terminals an agent tells of, a piece at a time, each
//! call put in the shape v1 has for it.

use std::borrow::Cow;
use std::collections::HashMap;

use serde_json::{Value, json};

use super::patch::parts;
use crate::acp::text;

/// The tool calls and terminals a session has told of.
#[derive(Default)]
pub(super) struct Calls {
    calls: HashMap<String, Held>,
    /// What each terminal has printed, by its id.
    terminals: HashMap<String, Vec<u8>>,
}

/// What a tool call holds.
#[derive(Default)]
struct Held {
    content: Vec<Value>,
    /// The state it ended in, once it has.
    over: Option<String>,
}

impl Calls {
    /// `update` as v1 has it; none where it says nothing of a call yet.
    pub(super) fn read<'u>(&mut self, update: &'u Value) -> Option<Cow<'u, Value>> {
        let of = |key| text(update, key).map(str::to_owned);
        let update = match text(update, "sessionUpdate").unwrap_or_default() {
            "tool_call_update" => self.call(update.clone()),
            "tool_call_content_chunk" => {
                let id = of("toolCallId")?;
                let held = self.calls.entry(id.clone()).or_default();
                held.content.extend(parts(update.get("content")?));
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": id,
                    "content": held.content })
            }
            "terminal_output_chunk" => {
                let more = text(update, "data").and_then(decoded)?;
                let printed = self.terminals.entry(of("terminalId")?).or_default();
                printed.extend(more);
                return None;
            }
            "terminal_update" => {
                let id = of("terminalId")?;
                let kept = self.terminals.entry(id.clone()).or_default();
                match update.get("output") {
                    Some(Value::Null) => kept.clear(),
                    all => {
                        if let Some(all) = all.and_then(|all| decoded(text(all, "data")?)) {
                            *kept = all;
                        }
                    }
                }
                // The call that shows it may have ended before it did.
                update.get("exitStatus").filter(|exit| !exit.is_null())?;
                let shows = |part: &Value| text(part, "terminalId") == Some(&id);
                let (call, held) = self
                    .calls
                    .iter()
                    .find(|(_, held)| held.over.is_some() && held.content.iter().any(shows))?;
                json!({ "sessionUpdate": "tool_call_update", "toolCallId": call,
                    "status": held.over, "rawOutput": printed(&self.terminals, &held.content) })
            }
            _ => return Some(Cow::Borrowed(update)),
        };
        Some(Cow::Owned(update))
    }

    /// What `params`, of a request to allow something, are about, as the tool
    /// call v1 has there. ⚠ What is no call is said to be there all the same.
    pub(super) fn asked(&mut self, params: &Value) -> Value {
        let subject = &params["subject"];
        match text(subject, "type") {
            Some("tool_call") => self.call(subject["toolCall"].clone()),
            Some("command") => json!({
                "toolCallId": subject["toolCallId"],
                "kind": "execute",
                "rawInput": { "command": subject["command"], "cwd": subject["cwd"] },
            }),
            _ if subject.is_null() => Value::Null,
            kind => json!({ "content": [{ "type": kind }] }),
        }
    }

    /// `said`, of a tool call, with what that holds as v1 has it, and once it
    /// is over what its terminals printed.
    fn call(&mut self, mut said: Value) -> Value {
        // To v1 what is null was not said: here it is taken back.
        for (field, nothing) in [
            ("title", json!("")),
            ("kind", json!("")),
            ("name", json!("")),
            // The state a call begins in.
            ("status", json!("pending")),
            ("rawInput", json!("")),
            ("locations", json!([])),
            ("content", json!([])),
        ] {
            if said.get(field).is_some_and(Value::is_null) {
                said[field] = nothing;
            }
        }
        let content = said.get("content").and_then(Value::as_array);
        let content = content.map(|all| all.iter().flat_map(parts).collect::<Vec<_>>());
        if let Some(content) = &content {
            said["content"] = json!(content);
        }
        let Some(id) = text(&said, "toolCallId") else {
            return said;
        };
        let held = self.calls.entry(id.to_owned()).or_default();
        if let Some(content) = content {
            held.content = content;
        }
        if let Some(status @ ("completed" | "failed" | "cancelled")) = text(&said, "status") {
            held.over = Some(status.to_owned());
            if let Some(printed) = printed(&self.terminals, &held.content) {
                said["rawOutput"] = json!(printed);
            }
        }
        said
    }
}

/// What the ones of `terminals` that `content`, of a call, shows have
/// printed, if anything.
fn printed(terminals: &HashMap<String, Vec<u8>>, content: &[Value]) -> Option<String> {
    let shown = content
        .iter()
        .filter(|part| text(part, "type") == Some("terminal"))
        .filter_map(|part| terminals.get(text(part, "terminalId")?));
    let all: Vec<u8> = shown.flatten().copied().collect();
    (!all.is_empty()).then(|| String::from_utf8_lossy(&all).into_owned())
}

/// The bytes `text` is in base64; none where it is none.
fn decoded(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let (mut held, mut bits) = (0u32, 0);
    for letter in text.trim_end_matches('=').bytes() {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        held = held << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(u8::try_from(held >> bits & 0xff).ok()?);
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_terminal_printed_is_read_from_base64() {
        for (written, bytes) in [
            ("", Some(&b""[..])),
            ("Zg==", Some(b"f")),
            ("Zm8=", Some(b"fo")),
            ("Zm9v", Some(b"foo")),
            ("+/8A", Some(&[0xfb, 0xff, 0])),
            ("Zm9v\n", None),
            ("Zm-_", None),
        ] {
            assert_eq!(decoded(written).as_deref(), bytes, "{written:?}");
        }
    }

    #[test]
    fn a_state_taken_back_is_the_one_a_call_begins_in() {
        let mut calls = Calls::default();
        let told = |status: Value| json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","status":status});
        let begun = told(json!("in_progress"));
        assert_eq!(calls.read(&begun).unwrap()["status"], "in_progress");
        assert_eq!(calls.read(&told(Value::Null)).unwrap()["status"], "pending");
        // What a request to allow the call says of it is read the same.
        let asked = json!({"subject":{"type":"tool_call",
            "toolCall":{"toolCallId":"t1","status":null}}});
        assert_eq!(calls.asked(&asked)["status"], "pending");
        // What is left out was not said.
        let update = json!({"sessionUpdate":"tool_call_update","toolCallId":"t1"});
        assert_eq!(calls.read(&update).unwrap().get("status"), None);
    }
}
