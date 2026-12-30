//! What an agent says in a turn, as the text that is drawn, kept and told to
//! the next agent.

use std::collections::HashMap;

use serde_json::Value;

use crate::acp::event::{self, Content};
use crate::acp::text;

/// The messages an agent says, by the ids it gives them.
#[derive(Default)]
pub(super) struct Message {
    /// The one it is in the middle of.
    now: Option<String>,
    /// The text of each so far.
    said: HashMap<String, String>,
}

impl Message {
    /// What `update` adds to what was said before it, whose last line is
    /// still `open` or not: a chunk, or a message that a v2 agent tells whole,
    /// of which only what its chunks have not said is new. By the protocol
    /// another id is another message, which begins on a line of its own; so
    /// does what is no text, which is said to be there.
    pub(super) fn hear(&mut self, update: event::Message<'_>, open: bool) -> String {
        let id = update.id;
        let before = id.and_then(|id| self.said.get(id));
        let mut whole = String::new();
        let (from, mut apart) = match update.content {
            Content::Whole(blocks) => {
                blocks.iter().for_each(|block| add(&mut whole, block));
                match before.filter(|before| whole.starts_with(before.as_str())) {
                    Some(before) => (before.len(), false),
                    // ⚠ What is drawn cannot be taken back: the words that
                    // take its place are drawn below it.
                    None => (0, before.is_some()),
                }
            }
            Content::Chunk(block) => {
                whole.push_str(before.map_or("", String::as_str));
                let from = whole.len();
                add(&mut whole, block);
                (from, text(block, "text").is_none())
            }
        };
        let part = whole.split_off(from);
        if part.is_empty() {
            return part;
        }
        if let Some(id) = id {
            whole.push_str(&part);
            self.said.insert(id.to_owned(), whole);
            apart |= self.now.as_deref() != Some(id);
            self.now = Some(id.to_owned());
        }
        if open && apart && !part.starts_with('\n') {
            return format!("\n{part}");
        }
        part
    }
}

/// Adds `block`, of a message, to the `said` before it in that.
fn add(said: &mut String, block: &Value) {
    match (text(block, "text"), text(block, "type")) {
        (Some(text), _) => said.push_str(text),
        (None, None | Some("text")) => {}
        (None, Some(kind)) => {
            if !said.is_empty() && !said.ends_with('\n') {
                said.push('\n');
            }
            let held = block.get("resource").unwrap_or(block);
            said.push_str(&match text(held, "uri") {
                Some(uri) => format!("(see {uri})\n"),
                None => format!("(not shown here: {kind})\n"),
            });
        }
    }
}
