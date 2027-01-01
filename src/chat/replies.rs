//! What an agent says in a session, as the text that is drawn, kept and told
//! to the next agent.

use crate::acp::event::{self, Block, Content};

/// The messages an agent says, in the order they come.
#[derive(Default)]
pub(super) struct Messages {
    pieces: Vec<Piece>,
    /// The id of the one it was in the middle of last: not the last there is,
    /// where that is told again.
    latest: Option<String>,
}

/// A message, or as much of one as was said before something else came.
struct Piece {
    /// The id its agent gave the message.
    id: Option<String>,
    text: String,
    /// Whether it begins on a line of its own.
    apart: bool,
    /// Whether something that is no message, a tool call say, came behind it.
    ended: bool,
}

/// What there is to draw of a message by what an agent has just said.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum News {
    Text(String),
    /// All that was said of it is taken back.
    TakenBack,
}

impl Messages {
    /// Takes `message`: what is new by it, below what was said before it,
    /// whose last line is still `open` or not. Of a message told whole that is
    /// only what its chunks have not said. By the protocol another id is
    /// another message, which begins on a line of its own; so does what is no
    /// text, which is said to be there.
    pub(super) fn hear(&mut self, message: &event::Message, open: bool) -> News {
        let id = message.id.as_deref();
        let its = |piece: &Piece| id.is_some() && piece.id.as_deref() == id;
        let known = self.pieces.iter().any(its);
        let before = self.pieces.iter().filter(|piece| its(piece));
        let mut whole: String = before.map(|piece| piece.text.as_str()).collect();
        let (part, mut apart) = match &message.content {
            Content::Chunk(blocks) => {
                let from = whole.len();
                blocks.iter().for_each(|block| add(&mut whole, block));
                let text = matches!(blocks.first(), Some(Block::Text(_)));
                (whole.split_off(from), !text)
            }
            Content::Whole(blocks) => {
                let mut now = String::new();
                blocks.iter().for_each(|block| add(&mut now, block));
                if known && !now.starts_with(&whole) {
                    // ⚠ What is drawn cannot be taken back: the words that
                    // take its place are drawn below it.
                    self.replace(id, &now);
                    self.latest = message.id.clone();
                    return match now.is_empty() {
                        true => News::TakenBack,
                        false => News::Text(below(now, open)),
                    };
                }
                (now.split_off(whole.len()), false)
            }
        };
        if part.is_empty() {
            return News::Text(part);
        }
        apart |= id.is_some() && !(known && self.latest.as_deref() == id);
        self.latest = message.id.clone();
        let mine = |piece: &&mut Piece| piece.id.as_deref() == id;
        let piece = if id.is_some() {
            self.pieces.iter_mut().rev().find(mine)
        } else {
            self.pieces.last_mut().filter(mine).filter(|_| !apart)
        };
        match piece.filter(|piece| !piece.ended) {
            Some(piece) => piece.text.push_str(&part),
            None => self.pieces.push(Piece {
                id: message.id.clone(),
                text: part.clone(),
                apart,
                ended: false,
            }),
        }
        News::Text(if apart { below(part, open) } else { part })
    }

    /// Puts `now` where what was said of the message `id` stands.
    fn replace(&mut self, id: Option<&str>, now: &str) {
        let mut now = Some(now).filter(|now| !now.is_empty());
        self.pieces.retain_mut(|piece| {
            if piece.id.as_deref() != id {
                return true;
            }
            now.take()
                .map(|now| now.clone_into(&mut piece.text))
                .is_some()
        });
    }

    /// Forgets all but the one it was in the middle of: what that has yet to
    /// say of it may come behind what the person sends meanwhile.
    pub(super) fn begins(&mut self) {
        let latest = self.latest.clone().filter(|id| self.knows(Some(id)));
        self.pieces
            .retain(|piece| latest.is_some() && piece.id == latest);
    }

    /// Whether anything was said of the message `id`.
    pub(super) fn knows(&self, id: Option<&str>) -> bool {
        id.is_some() && self.pieces.iter().any(|piece| piece.id.as_deref() == id)
    }

    /// The current contents of a named message, including any replacement.
    pub(super) fn named(&self, id: &str) -> String {
        self.pieces
            .iter()
            .filter(|piece| piece.id.as_deref() == Some(id))
            .map(|piece| piece.text.as_str())
            .collect()
    }

    /// Something that is no message came: text on either side of it is two
    /// things said.
    pub(super) fn breaks(&mut self) {
        // The one said last need not stand last.
        for piece in &mut self.pieces {
            piece.ended = true;
        }
    }

    /// All that is said by now, but for what was taken back.
    pub(super) fn text(&self) -> String {
        let mut said = String::new();
        let ends = |said: &mut String| {
            if !said.is_empty() && !said.ends_with('\n') {
                said.push('\n');
            }
        };
        for piece in &self.pieces {
            if piece.apart && !piece.text.starts_with('\n') {
                ends(&mut said);
            }
            said.push_str(&piece.text);
            if piece.ended {
                ends(&mut said);
            }
        }
        said
    }
}

/// `part` on a line of its own, where the one before it is `open`.
fn below(part: String, open: bool) -> String {
    if open && !part.starts_with('\n') {
        return format!("\n{part}");
    }
    part
}

/// Adds `block`, of a message, to the `said` before it in that.
fn add(said: &mut String, block: &Block) {
    match block {
        Block::Text(text) => said.push_str(text),
        Block::Other { kind, uri } => {
            if !said.is_empty() && !said.ends_with('\n') {
                said.push('\n');
            }
            said.push_str(&match uri {
                Some(uri) => format!("(see {uri})\n"),
                None => format!("(not shown here: {kind})\n"),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: Option<&str>, content: Content) -> event::Message {
        event::Message {
            id: id.map(str::to_owned),
            content,
        }
    }

    fn text(said: &str) -> Vec<Block> {
        vec![Block::Text(said.to_owned())]
    }

    /// A message told again takes the place of what was said of it, wherever
    /// in the answer that stands; only what is new of it is drawn, below.
    #[test]
    fn a_message_told_again_keeps_its_place() {
        let mut said = Messages::default();
        let mut hear = |id, content| match said.hear(&message(id, content), true) {
            News::Text(new) => new,
            News::TakenBack => "(taken back)".to_owned(),
        };
        assert_eq!(hear(Some("1"), Content::Chunk(text("One"))), "\nOne");
        assert_eq!(hear(Some("1"), Content::Chunk(text(" two"))), " two");
        assert_eq!(hear(Some("2"), Content::Chunk(text("Three."))), "\nThree.");
        // All of it, with more behind it, and then another text.
        assert_eq!(hear(Some("1"), Content::Whole(text("One two."))), "\n.");
        assert_eq!(hear(Some("1"), Content::Whole(text("One two."))), "");
        assert_eq!(hear(Some("1"), Content::Whole(text("1 2."))), "\n1 2.");
        // It goes on where that was said, though another stands behind it.
        assert_eq!(hear(Some("1"), Content::Chunk(text(" 3."))), " 3.");
        assert_eq!(hear(Some("2"), Content::Chunk(text(" 4."))), "\n 4.");
        assert_eq!(said.text(), "1 2. 3.\nThree. 4.");
        let mut hear = |id, content| said.hear(&message(id, content), false);
        assert_eq!(hear(Some("1"), Content::Whole(Vec::new())), News::TakenBack);
        assert_eq!(
            hear(Some("1"), Content::Whole(Vec::new())),
            News::Text(String::new())
        );
        assert_eq!(
            hear(Some("1"), Content::Chunk(text("Back"))),
            News::Text("Back".to_owned())
        );
        assert_eq!(said.text(), "Three. 4.\nBack");
    }

    /// What stands on either side of a tool call is two things said, and what
    /// has no id goes on with what was said last.
    #[test]
    fn a_tool_call_parts_what_is_said_around_it() {
        let mut said = Messages::default();
        for part in ["I ", "look."] {
            said.hear(&message(None, Content::Chunk(text(part))), false);
        }
        said.breaks();
        assert_eq!(said.text(), "I look.\n");
        said.hear(&message(None, Content::Chunk(text("Found"))), false);
        let link = Block::Other {
            kind: "resource_link".to_owned(),
            uri: Some("file:///a".to_owned()),
        };
        said.hear(&message(None, Content::Chunk(vec![link])), false);
        said.hear(&message(None, Content::Chunk(text("it."))), false);
        assert_eq!(said.text(), "I look.\nFound\n(see file:///a)\nit.");
    }
}
