//! An agent's answer as its messages stand: chunks appended, and whole
//! messages that extend, replace or clear what was said.

use agent_client_protocol::v2::schema;

use super::{Heard, same};
use crate::acp::{Incoming, Sink, protocol};

/// Append-only consumers receive a replacement only when the agent revises earlier content.
#[derive(Default)]
pub(super) struct Transcript {
    parts: Vec<Option<protocol::ContentChunk>>,
}

impl Heard {
    /// Revisions must preserve the same text breaks as streamed tool updates.
    pub(super) fn tool_break(&mut self) {
        if let Some(turn) = &mut self.turn
            && turn.messages.parts.last().is_some_and(Option::is_some)
        {
            turn.messages.parts.push(None);
        }
    }
}

impl Transcript {
    pub(super) fn append(&mut self, chunk: protocol::ContentChunk, sink: &Sink) {
        let empty = protocol::ContentBlock::from("");
        let unsaid = self
            .parts
            .iter()
            .rev()
            .take_while(|part| {
                part.as_ref()
                    .is_none_or(|part| part.message_id != chunk.message_id)
            })
            .all(|part| part.as_ref().is_some_and(|part| part.content == empty));
        if let Some(at) = self.parts.iter().rposition(|part| {
            part.as_ref()
                .is_some_and(|part| part.message_id == chunk.message_id)
        }) && self
            .parts
            .get(at + 1..)
            .is_some_and(|later| later.iter().any(Option::is_some))
            && let Some(prior) = self.parts.get_mut(at).and_then(Option::as_mut)
        {
            let shown = chunk.clone();
            if !append_text(&mut prior.content, &chunk.content) {
                self.parts.insert(at + 1, Some(chunk));
            }
            // Behind it are only messages yet to say anything: nothing drawn moves.
            if unsaid {
                sink(Incoming::Update(Box::new(
                    protocol::SessionUpdate::AgentMessageChunk(shown),
                )));
            } else {
                self.revised(sink);
            }
            return;
        }
        let appended = self
            .parts
            .last_mut()
            .and_then(Option::as_mut)
            .is_some_and(|previous| {
                previous.message_id == chunk.message_id
                    && append_text(&mut previous.content, &chunk.content)
            });
        if !appended {
            self.parts.push(Some(chunk.clone()));
        }
        sink(Incoming::Update(Box::new(
            protocol::SessionUpdate::AgentMessageChunk(chunk),
        )));
    }

    pub(super) fn replace(&mut self, message: schema::AgentMessage, sink: &Sink) {
        let id = protocol::MessageId::new(message.message_id.0);
        let belongs = |part: &Option<protocol::ContentChunk>| {
            part.as_ref()
                .is_some_and(|chunk| chunk.message_id.as_ref() == Some(&id))
        };
        let chunks = |block| protocol::ContentChunk::new(block).message_id(id.clone());
        let empty = protocol::ContentBlock::from("");
        if !self.parts.iter().any(belongs) {
            self.parts.push(Some(chunks(empty.clone())));
        }
        if message.content.is_undefined() {
            return;
        }
        let mut content: Vec<protocol::ContentBlock> = Vec::new();
        for block in message
            .content
            .take()
            .into_iter()
            .flatten()
            .filter_map(|block| same(&block))
        {
            if block != empty
                && !content
                    .last_mut()
                    .is_some_and(|prior| append_text(prior, &block))
            {
                content.push(block);
            }
        }
        let mut previous = Vec::new();
        for part in self.parts.iter().filter(|part| belongs(part)).flatten() {
            if part.content != empty
                && !previous
                    .last_mut()
                    .is_some_and(|prior| append_text(prior, &part.content))
            {
                previous.push(part.content.clone());
            }
        }
        let shared = previous
            .iter()
            .zip(&content)
            .take_while(|(a, b)| a == b)
            .count();
        if shared == previous.len() && shared == content.len() {
            return;
        }
        let later_unsaid = self
            .parts
            .iter()
            .rev()
            .take_while(|part| !belongs(part))
            .all(|part| part.as_ref().is_some_and(|chunk| chunk.content == empty));
        if previous.is_empty() || later_unsaid {
            let mut more = content.get(shared..).unwrap_or_default().to_vec();
            let extends = if shared == previous.len() {
                true
            } else if shared + 1 == previous.len()
                && let Some(protocol::ContentBlock::Text(old)) = previous.get(shared)
                && let Some(protocol::ContentBlock::Text(new)) = more.first_mut()
                && old.annotations == new.annotations
                && old.meta == new.meta
                && let Some(suffix) = new.text.strip_prefix(&old.text)
            {
                new.text = suffix.to_owned();
                true
            } else {
                false
            };
            if extends {
                for block in more {
                    self.append(chunks(block), sink);
                }
                return;
            }
        }
        let offset = self
            .parts
            .iter()
            .position(belongs)
            .unwrap_or(self.parts.len());
        self.parts.retain(|part| !belongs(part));
        if content.is_empty() {
            // Keep its position if a later upsert restores a cleared message.
            content.push(empty);
        }
        self.parts
            .splice(offset..offset, content.into_iter().map(chunks).map(Some));
        self.revised(sink);
    }

    fn revised(&self, sink: &Sink) {
        let mut revised = Vec::new();
        let mut mid_line = false;
        for part in &self.parts {
            if let Some(chunk) = part {
                if let protocol::ContentBlock::Text(text) = &chunk.content {
                    if text.text.is_empty() {
                        continue;
                    }
                    mid_line = !text.text.ends_with('\n');
                }
                revised.push(chunk.clone());
            } else if mid_line {
                revised.push(protocol::ContentChunk::new("\n".into()));
                mid_line = false;
            }
        }
        sink(Incoming::Revised(revised));
    }
}

fn append_text(old: &mut protocol::ContentBlock, new: &protocol::ContentBlock) -> bool {
    if let (protocol::ContentBlock::Text(old), protocol::ContentBlock::Text(new)) = (old, new)
        && old.annotations == new.annotations
        && old.meta == new.meta
    {
        old.text.push_str(&new.text);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// Empty and cleared messages retain their ordering and repeated empty updates are silent.
    #[test]
    fn second_version_empty_messages_keep_their_place() {
        use serde_json::json;
        let (send, receive) = std::sync::mpsc::channel();
        let sink: Sink = Arc::new(move |event| send.send(event).unwrap());
        let mut messages = Transcript::default();
        let mut patch = |fields| messages.replace(serde_json::from_value(fields).unwrap(), &sink);
        patch(json!({"messageId":"a"}));
        patch(json!({"messageId":"b","content":[{"type":"text","text":"second"}]}));
        assert!(matches!(receive.try_recv().unwrap(), Incoming::Update(_)));
        patch(json!({"messageId":"a","content":[{"type":"text","text":"first"}]}));
        let first =
            protocol::ContentChunk::new("first".into()).message_id(protocol::MessageId::new("a"));
        let second =
            protocol::ContentChunk::new("second".into()).message_id(protocol::MessageId::new("b"));
        assert_eq!(
            receive.try_recv().unwrap(),
            Incoming::Revised(vec![first, second.clone()])
        );
        patch(json!({"messageId":"a","content":null}));
        assert_eq!(receive.try_recv().unwrap(), Incoming::Revised(vec![second]));
        patch(json!({"messageId":"a","content":[]}));
        assert!(receive.try_recv().is_err());
    }

    /// A message yet to say anything, behind one still being said, moves nothing drawn.
    #[test]
    fn second_version_text_before_an_unsaid_message_is_appended() {
        use serde_json::json;
        let (send, receive) = std::sync::mpsc::channel();
        let sink: Sink = Arc::new(move |event| send.send(event).unwrap());
        let mut messages = Transcript::default();
        let chunk = |id: &str, text: &str| {
            protocol::ContentChunk::new(text.into()).message_id(protocol::MessageId::new(id))
        };
        let said = |text: &str, id: &str| {
            Incoming::Update(Box::new(protocol::SessionUpdate::AgentMessageChunk(chunk(
                id, text,
            ))))
        };
        messages.append(chunk("a", "one"), &sink);
        assert_eq!(receive.try_recv().unwrap(), said("one", "a"));
        messages.replace(
            serde_json::from_value(json!({"messageId":"b"})).unwrap(),
            &sink,
        );
        assert!(receive.try_recv().is_err());
        messages.append(chunk("a", " two"), &sink);
        assert_eq!(receive.try_recv().unwrap(), said(" two", "a"));
        messages.replace(
            serde_json::from_value(
                json!({"messageId":"a","content":[{"type":"text","text":"one two more"}]}),
            )
            .unwrap(),
            &sink,
        );
        assert_eq!(receive.try_recv().unwrap(), said(" more", "a"));
        messages.append(chunk("b", " three"), &sink);
        assert_eq!(receive.try_recv().unwrap(), said(" three", "b"));
        assert!(receive.try_recv().is_err());
    }
}
