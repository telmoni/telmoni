//! A turn over v2: the answer to the message says only that the session has
//! it, and the end of the work on it comes by itself, before that or after.

use serde_json::Value;

use crate::acp::shared::event::Stop;
use crate::acp::{RpcError, text};

/// What an agent has said of its work since a turn's message was sent. ⚠ That
/// is its session's work: it may be on something else, begun before the
/// message or taken up first. Nothing an agent sends says which message a
/// rest of its session is the end of the work on, so that is told by where
/// each thing came among the others.
pub(crate) struct Work {
    prompt: Prompt,
    /// How many things it has told of since the message was sent that have a
    /// place among the others: each word on its state, the first on each of
    /// the person's messages, and its answer. One is at the place of its
    /// number, from one.
    told: usize,
    /// Where it first told of each of the person's messages, by their ids:
    /// by the protocol that is where a message stands in the conversation.
    placed: Vec<(String, usize)>,
    /// Where its answer to the message came.
    answered: Option<usize>,
    /// Where the work it is at, or was last at, began: before all of it for
    /// what was going as the message was sent.
    began: usize,
    /// Where it last said something of its own.
    spoke: Option<usize>,
    ended: Option<Ended>,
}

enum Prompt {
    /// Yet to be answered.
    Sent,
    /// The agent's session has it, as the message with this id.
    Accepted(String),
    Failed(RpcError),
}

/// Work that has ended.
struct Ended {
    how: Result<Stop, RpcError>,
    /// Where it began, and where it ended.
    began: usize,
    at: usize,
    /// Whether the agent said anything of its own in it.
    said: bool,
}

impl Ended {
    /// Whether it ended as work that is done does. ⚠ So does work on
    /// something else, with nothing said to the person.
    fn well(&self) -> bool {
        matches!(self.how, Ok(Stop::EndTurn | Stop::Unsaid))
    }
}

impl Work {
    /// That of a turn whose message is being sent.
    pub(super) fn new() -> Self {
        Self {
            prompt: Prompt::Sent,
            told: 0,
            placed: Vec::new(),
            answered: None,
            began: 0,
            spoke: None,
            ended: None,
        }
    }

    /// The place of what it tells of now.
    fn next(&mut self) -> usize {
        self.told += 1;
        self.told
    }

    /// Takes the answer to the message: whether the agent has it, where that
    /// is sure.
    pub(crate) fn answered(&mut self, result: Result<Value, RpcError>) -> Option<bool> {
        self.prompt = match result.map(|answer| text(&answer, "messageId").map(str::to_owned)) {
            Ok(Some(id)) => {
                self.answered = Some(self.next());
                Prompt::Accepted(id)
            }
            Ok(None) => Prompt::Failed(RpcError::unanswered("the agent returned no messageId")),
            Err(error) => Prompt::Failed(error),
        };
        match &self.prompt {
            Prompt::Accepted(_) => Some(true),
            Prompt::Failed(error) if error.code.is_some() => Some(false),
            _ => None,
        }
    }

    /// Whether the message is yet to be answered.
    pub(crate) fn unanswered(&self) -> bool {
        matches!(self.prompt, Prompt::Sent)
    }

    /// Whether the agent's session has the message.
    pub(crate) fn received(&self) -> bool {
        matches!(self.prompt, Prompt::Accepted(_))
    }

    /// The message of the person's that `update` tells of, if any.
    fn message(update: &Value) -> Option<&str> {
        let kind = text(update, "sessionUpdate")?;
        let its = matches!(kind, "user_message" | "user_message_chunk");
        text(update, "messageId").filter(|_| its)
    }

    /// Where the agent first told of the message `id`.
    fn place(&self, id: &str) -> Option<usize> {
        let mut placed = self.placed.iter();
        placed.find(|(placed, _)| placed == id).map(|(_, at)| *at)
    }

    /// Keeps where `update` tells of one of the person's messages, if of any
    /// and for the first time.
    pub(crate) fn heard(&mut self, update: &Value) {
        if let Some(id) = Self::message(update)
            && self.place(id).is_none()
        {
            let at = self.next();
            self.placed.push((id.to_owned(), at));
        }
    }

    /// Whether `update` is the first word on where the turn's own message
    /// stands: its agent is yet to work on what stands there.
    pub(crate) fn places(&self, update: &Value) -> bool {
        let Prompt::Accepted(own) = &self.prompt else {
            return false;
        };
        Self::message(update).is_some_and(|id| id == own && self.place(id).is_none())
    }

    /// Takes it that the agent says something of its own: what is kept as
    /// its answer. ⚠ Nothing else is such a word: a call may be of work it
    /// has going beside its turns, and what an agent it started says is not
    /// its own.
    pub(crate) fn says(&mut self) {
        self.spoke = Some(self.told);
    }

    /// By when the agent had the message for sure: it answers once it has
    /// it, and tells of it no sooner.
    fn had(&self, id: &str) -> Option<usize> {
        self.place(id).into_iter().chain(self.answered).min()
    }

    /// Whether the agent is hardly done, where the end of its work is not
    /// sure: it has said nothing since the message was sent, and what ended
    /// had begun before it had that, or may have.
    pub(crate) fn silent(&self) -> bool {
        let after = || match (&self.prompt, &self.ended) {
            (Prompt::Accepted(id), Some(ended)) => {
                self.had(id).is_some_and(|had| ended.began > had)
            }
            _ => false,
        };
        self.spoke.is_none() && !after()
    }

    /// Takes the word, `update`, that the session `begins` to work, or ends.
    pub(crate) fn state(&mut self, begins: bool, update: &Value) {
        let at = self.next();
        if begins {
            self.began = at;
            return;
        }
        self.ended = Some(Ended {
            how: ending(update),
            began: self.began,
            at,
            said: self.spoke.is_some_and(|spoke| spoke >= self.began),
        });
    }

    /// How the turn ended, and whether that is sure, its session being `busy`
    /// or not, and told to stop where it is `cancelling`: none while the
    /// message is unanswered, or worked on, or yet to be. ⚠ The rest of a
    /// session is the end of the work on a message for sure only where that
    /// work began once the agent had the message, and the agent has said
    /// something in it or says that it did not end well: a rest with nothing
    /// said may be that of work it has going beside its turns. Told to stop,
    /// a turn whose end is not sure was stopped, whenever that was: it has
    /// not ended by itself.
    pub(crate) fn over(
        &self,
        busy: bool,
        cancelling: bool,
    ) -> Option<(Result<Stop, RpcError>, bool)> {
        if busy {
            return None;
        }
        let id = match &self.prompt {
            Prompt::Sent => return None,
            Prompt::Failed(error) => return Some((Err(error.clone()), true)),
            Prompt::Accepted(id) => id,
        };
        // Stopped before it began, an agent has nothing it need end.
        let stopped = || cancelling.then_some((Ok(Stop::Cancelled), false));
        let Some(ended) = &self.ended else {
            return stopped();
        };
        // ⚠ What ended before the message stood in the conversation was not
        // the work on it: that is yet to begin, however long it takes.
        if self.place(id).is_some_and(|placed| placed > ended.at) {
            return stopped();
        }
        let after = self.had(id).is_some_and(|had| ended.began > had);
        let sure = after && (ended.said || !ended.well());
        if !sure && cancelling {
            return Some((Ok(Stop::Cancelled), false));
        }
        Some((ended.how.clone(), sure))
    }
}

/// How the work of an agent ended, by the `update` that says it rests.
fn ending(update: &Value) -> Result<Stop, RpcError> {
    match text(update, "stopReason") {
        Some("error") => {
            let why = RpcError::read(&update["error"])
                .unwrap_or_else(|| RpcError::unanswered("it did not say why"));
            // It is the agent's own failure: it need not say more.
            Err(RpcError {
                code: why.code.or(Some(-32603)),
                ..why
            })
        }
        reason => Ok(reason.map_or(Stop::Unsaid, Stop::read)),
    }
}
