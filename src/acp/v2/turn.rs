//! A turn over v2: the answer to the message says only that the session has
//! it, and the end of the work on it comes by itself, before that or after.

use serde_json::{Value, json};

use crate::acp::{RpcError, text};

/// What an agent has said of its work since a turn's message was sent. ⚠ That
/// is its session's work: it may be on something else, begun before the
/// message or taken up first.
pub(crate) struct Work {
    prompt: Prompt,
    /// Whether what it is at, or was last at, began before.
    earlier: bool,
    /// The person's messages it has told of since.
    told: Vec<String>,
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
    how: Result<Value, RpcError>,
    /// The messages it was on, as far as that is sure.
    on: Vec<String>,
}

impl Work {
    /// That of a turn whose message is sent while its session is `busy`, or
    /// is not.
    pub(super) fn new(busy: bool) -> Self {
        Self {
            prompt: Prompt::Sent,
            earlier: busy,
            told: Vec::new(),
            ended: None,
        }
    }

    /// Takes the answer to the message: whether the agent has it, where that
    /// is sure.
    pub(crate) fn answered(&mut self, result: Result<Value, RpcError>) -> Option<bool> {
        self.prompt = match result.map(|answer| text(&answer, "messageId").map(str::to_owned)) {
            Ok(Some(id)) => Prompt::Accepted(id),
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

    /// Keeps which of the person's messages `update` tells of, if any.
    pub(crate) fn heard(&mut self, update: &Value) {
        if let Some("user_message" | "user_message_chunk") = text(update, "sessionUpdate") {
            self.told
                .extend(text(update, "messageId").map(str::to_owned));
        }
    }

    /// Takes the word, `update`, that the session `begins` to work, or ends.
    pub(crate) fn state(&mut self, begins: bool, update: &Value) {
        if begins {
            self.earlier = false;
            return;
        }
        let mut on = Vec::new();
        if !self.earlier {
            on.clone_from(&self.told);
            if let Prompt::Accepted(id) = &self.prompt {
                on.push(id.clone());
            }
        }
        let how = ending(update);
        self.ended = Some(Ended { how, on });
    }

    /// How the turn ended, and whether that is sure, its session being `busy`
    /// or not, and told to stop where it is `cancelling`: none while the
    /// message is unanswered, or worked on.
    pub(crate) fn over(
        &self,
        busy: bool,
        cancelling: bool,
    ) -> Option<(Result<Value, RpcError>, bool)> {
        if busy {
            return None;
        }
        match (&self.prompt, &self.ended) {
            (Prompt::Sent, _) => None,
            (Prompt::Failed(error), _) => Some((Err(error.clone()), true)),
            (Prompt::Accepted(id), Some(ended)) => Some((ended.how.clone(), ended.on.contains(id))),
            // Stopped before it began, an agent has nothing it need end.
            (Prompt::Accepted(_), None) => {
                cancelling.then(|| (Ok(json!({ "stopReason": "cancelled" })), false))
            }
        }
    }
}

/// How the work of an agent ended, by the `update` that says it rests.
fn ending(update: &Value) -> Result<Value, RpcError> {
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
        reason => Ok(json!({ "stopReason": reason.unwrap_or("reason unknown") })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the agent has a message is what its answer says. No answer,
    /// or one that names no message, says neither.
    #[test]
    fn an_answer_says_whether_the_agent_has_the_message() {
        let failed = |code| {
            Err(RpcError {
                code,
                message: "busy".to_owned(),
            })
        };
        for (answer, has_it) in [
            (Ok(json!({ "messageId": "m1" })), Some(true)),
            (failed(Some(-32603)), Some(false)),
            (failed(None), None),
            (Ok(json!({ "stopReason": "end_turn" })), None),
        ] {
            let mut work = Work::new(false);
            assert!(work.unanswered() && !work.received());
            assert_eq!(work.answered(answer.clone()), has_it, "{answer:?}");
            assert!(!work.unanswered(), "{answer:?}");
            assert_eq!(work.received(), has_it == Some(true), "{answer:?}");
            // One it has, it is yet to work on.
            let over = work.over(false, false);
            assert_eq!(over.is_none(), has_it == Some(true), "{answer:?}");
        }
    }

    /// The end of some work is the turn's for sure where that was on its
    /// message: begun after that was sent, and said to be on it by then.
    #[test]
    fn the_end_of_work_is_sure_of_the_messages_it_was_on() {
        #[derive(Debug)]
        enum Says {
            Begins,
            Ends,
            Has,
            Tells,
        }
        use Says::{Begins, Ends, Has, Tells};
        for (busy, all, sure) in [
            (false, &[Has, Begins, Ends][..], true),
            (false, &[Begins, Tells, Ends, Has], true),
            (false, &[Begins, Ends, Has], false),
            // It was at work on something else as the message was sent.
            (true, &[Has, Ends], false),
            (true, &[Has, Ends, Begins, Ends], true),
        ] {
            let mut work = Work::new(busy);
            for says in all {
                match says {
                    Begins => work.state(true, &json!({ "state": "running" })),
                    Ends => work.state(false, &json!({ "stopReason": "end_turn" })),
                    Has => {
                        work.answered(Ok(json!({ "messageId": "m1" })));
                    }
                    Tells => work.heard(&json!({
                        "sessionUpdate": "user_message", "messageId": "m1",
                    })),
                }
            }
            let how = Ok(json!({ "stopReason": "end_turn" }));
            assert_eq!(work.over(false, false), Some((how, sure)), "{all:?}");
            assert_eq!(work.over(true, false), None, "{all:?}");
        }
    }
}
