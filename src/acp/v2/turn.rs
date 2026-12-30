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

#[cfg(test)]
mod tests {
    use serde_json::json;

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
            let mut work = Work::new();
            assert!(work.unanswered() && !work.received());
            assert_eq!(work.answered(answer.clone()), has_it, "{answer:?}");
            assert!(!work.unanswered(), "{answer:?}");
            assert_eq!(work.received(), has_it == Some(true), "{answer:?}");
            // One it has, it is yet to work on.
            let over = work.over(false, false);
            assert_eq!(over.is_none(), has_it == Some(true), "{answer:?}");
        }
    }

    #[derive(Debug)]
    enum Says {
        /// Its session goes to work, and rests.
        Begins,
        Ends,
        /// It answers that it has the message, and tells where that stands.
        Has,
        Tells,
        /// It says something of its own.
        Talks,
    }

    /// The work of a turn of which its agent `says` all that, in order: each
    /// rest ends that work as `how` has it. ⚠ One that rests without having
    /// gone to work was at work as the message was sent.
    fn work(says: &[Says], how: &Value) -> Work {
        let mut work = Work::new();
        for says in says {
            match says {
                Says::Begins => work.state(true, &json!({ "state": "running" })),
                Says::Ends => work.state(false, how),
                Says::Has => {
                    work.answered(Ok(json!({ "messageId": "m1" })));
                }
                Says::Tells => work.heard(&json!({
                    "sessionUpdate": "user_message", "messageId": "m1",
                })),
                Says::Talks => work.says(),
            }
        }
        work
    }

    /// The end of some work is the turn's for sure where that began once the
    /// agent had the message, and the agent said something in it. ⚠ An agent
    /// can say that it works before it has the message, on this or another,
    /// and can rest with nothing said, as of work it has going beside its
    /// turns: neither is sure, and the turn waits a moment for it to begin.
    #[test]
    fn the_end_of_work_is_sure_where_that_answered_the_message() {
        use Says::{Begins, Ends, Has, Talks, Tells};
        for (all, sure) in [
            (&[Has, Begins, Talks, Ends][..], true),
            (&[Tells, Has, Begins, Talks, Ends], true),
            (&[Tells, Begins, Talks, Ends, Has], true),
            // With nothing said, it may yet begin on the message.
            (&[Has, Begins, Ends], false),
            (&[Tells, Begins, Ends, Has], false),
            // What it says before it goes to work is no word in that work.
            (&[Has, Talks, Begins, Ends], false),
            // It was at work before it had the message, on this or another:
            // what it says since may be of either.
            (&[Begins, Tells, Talks, Ends, Has], false),
            (&[Begins, Has, Talks, Ends], false),
            (&[Begins, Ends, Has], false),
            (&[Begins, Talks, Ends, Has], false),
            // What it says before it has the message is of something else.
            (&[Begins, Tells, Ends, Has], false),
            (&[Begins, Talks, Has, Ends], false),
            // It was at work on something else as the message was sent.
            (&[Has, Ends], false),
            (&[Has, Talks, Ends], false),
            (&[Has, Ends, Begins, Ends], false),
            (&[Has, Ends, Begins, Talks, Ends], true),
            (&[Has, Talks, Ends, Begins, Ends], false),
        ] {
            let work = work(all, &json!({ "stopReason": "end_turn" }));
            let how = Ok(Stop::EndTurn);
            assert_eq!(work.over(false, false), Some((how, sure)), "{all:?}");
            assert_eq!(work.over(true, false), None, "{all:?}");
        }
    }

    /// Work that began once the agent had the message, and did not end well,
    /// is the work on it though nothing was said: an agent that fails, is
    /// stopped or refuses need say no more. A rest that says nothing of how
    /// it ended is none of those.
    #[test]
    fn work_that_did_not_end_well_need_say_nothing() {
        use Says::{Begins, Ends, Has};
        let failed = json!({ "stopReason": "error", "error": { "code": -32000, "message": "no" } });
        for (how, sure) in [
            (json!({ "stopReason": "end_turn" }), false),
            (json!({}), false),
            (json!({ "stopReason": "cancelled" }), true),
            (json!({ "stopReason": "refusal" }), true),
            (json!({ "stopReason": "max_tokens" }), true),
            (json!({ "stopReason": "_paused" }), true),
            (failed, true),
        ] {
            let after = work(&[Has, Begins, Ends], &how);
            let over = after.over(false, false).map(|(_, sure)| sure);
            assert_eq!(over, Some(sure), "{how}");
            // Begun before it had the message, it may be other work.
            let before = work(&[Begins, Has, Ends], &how);
            let over = before.over(false, false).map(|(_, sure)| sure);
            assert_eq!(over, Some(false), "{how}");
        }
    }

    /// ⚠ A message stands where its agent first tells of it. Work that ended
    /// before that was not on it: the turn is not over, whatever time passes,
    /// until work that began behind it has ended.
    #[test]
    fn work_that_ended_before_the_message_stood_is_not_the_turns() {
        use Says::{Begins, Ends, Has, Talks, Tells};
        let ended = json!({ "stopReason": "end_turn" });
        for all in [
            &[Begins, Ends, Tells, Has][..],
            &[Begins, Ends, Has, Tells],
            &[Begins, Talks, Ends, Tells, Has],
            &[Ends, Tells, Has],
            &[Ends, Has, Tells],
        ] {
            let mut work = work(all, &ended);
            assert_eq!(work.over(false, false), None, "{all:?}");
            // Told to stop, it has nothing it need end.
            let stopped = Some((Ok(Stop::Cancelled), false));
            assert_eq!(work.over(false, true), stopped, "{all:?}");
            // The work behind it is the turn's.
            work.state(true, &json!({ "state": "running" }));
            work.says();
            work.state(false, &ended);
            let over = Some((Ok(Stop::EndTurn), true));
            assert_eq!(work.over(false, false), over, "{all:?}");
        }
        // Told of again, it stands where it stood.
        let mut work = work(&[Tells, Has, Begins, Talks, Ends, Tells], &ended);
        assert_eq!(work.over(false, false), Some((Ok(Stop::EndTurn), true)));
        // Another message than the turn's says nothing of where that stands.
        let other = json!({ "sessionUpdate": "user_message", "messageId": "m0" });
        assert!(!work.places(&other));
        work.heard(&other);
        assert_eq!(work.over(false, false), Some((Ok(Stop::EndTurn), true)));
    }

    /// The first word on where the turn's own message stands is one the turn
    /// waits for; the same said again is not, nor is one on another message,
    /// nor any before the agent has answered that it has the message.
    #[test]
    fn only_the_first_word_on_its_own_message_places_it() {
        let tells = |kind: &str, id: &str| json!({ "sessionUpdate": kind, "messageId": id });
        let mut work = Work::new();
        assert!(!work.places(&tells("user_message", "m1")));
        work.answered(Ok(json!({ "messageId": "m1" })));
        for kind in ["user_message", "user_message_chunk"] {
            assert!(work.places(&tells(kind, "m1")), "{kind}");
            assert!(!work.places(&tells(kind, "m2")), "{kind}");
        }
        assert!(!work.places(&tells("agent_message", "m1")));
        assert!(!work.places(&json!({ "sessionUpdate": "user_message" })));
        work.heard(&tells("user_message_chunk", "m1"));
        assert!(!work.places(&tells("user_message_chunk", "m1")));
        assert!(!work.places(&tells("user_message", "m1")));
    }

    /// ⚠ Stopped while its end is not sure, a turn was stopped: it has not
    /// ended as the work before did. Work that ends after that says itself
    /// how it ended.
    #[test]
    fn a_turn_stopped_while_its_end_is_not_sure_was_stopped() {
        use Says::{Begins, Ends, Has, Talks};
        let ended = json!({ "stopReason": "end_turn" });
        let mut unsure = work(&[Has, Ends], &ended);
        assert_eq!(unsure.over(false, false), Some((Ok(Stop::EndTurn), false)));
        let stopped = Some((Ok(Stop::Cancelled), false));
        assert_eq!(unsure.over(false, true), stopped);
        // It goes to work on the message all the same, and is stopped there.
        unsure.state(true, &json!({ "state": "running" }));
        assert_eq!(unsure.over(true, true), None);
        unsure.says();
        unsure.state(false, &json!({ "stopReason": "cancelled" }));
        let over = Some((Ok(Stop::Cancelled), true));
        assert_eq!(unsure.over(false, true), over);
        // Stopped before the work on it ended, that says how it ended.
        let mut sure = work(&[Has, Begins, Talks], &ended);
        sure.state(false, &ended);
        assert_eq!(sure.over(false, true), Some((Ok(Stop::EndTurn), true)));
        // One whose end is sure ended so, whatever is pressed behind it.
        let done = work(&[Has, Begins, Talks, Ends], &ended);
        assert_eq!(done.over(false, true), Some((Ok(Stop::EndTurn), true)));
    }

    /// ⚠ Told to stop while it was at work, with nothing said in that, a
    /// session that then rests has not answered the message for sure: the
    /// turn was stopped, whatever that work says of its own end.
    #[test]
    fn work_that_ends_unsure_once_the_turn_is_stopped_was_stopped() {
        use Says::{Begins, Ends, Has, Talks};
        let ended = json!({ "stopReason": "end_turn" });
        let stopped = Some((Ok(Stop::Cancelled), false));
        for all in [&[Has, Begins, Ends][..], &[Begins, Has, Ends], &[Has, Ends]] {
            let unsure = work(all, &ended);
            assert_eq!(
                unsure.over(false, false),
                Some((Ok(Stop::EndTurn), false)),
                "{all:?}"
            );
            assert_eq!(unsure.over(false, true), stopped, "{all:?}");
        }
        // One whose end is sure says itself how it ended.
        let sure = work(&[Has, Begins, Talks, Ends], &ended);
        assert_eq!(sure.over(false, true), Some((Ok(Stop::EndTurn), true)));
    }

    /// An agent that has said nothing since the message was sent is hardly
    /// done, unless the work that ended began once it had the message.
    #[test]
    fn an_agent_that_has_said_nothing_is_hardly_done() {
        use Says::{Begins, Ends, Has, Talks, Tells};
        let ended = json!({ "stopReason": "end_turn" });
        for (all, silent) in [
            (&[Has, Ends][..], true),
            (&[Tells, Has, Ends], true),
            (&[Begins, Has, Ends], true),
            (&[Begins, Ends, Has], true),
            (&[Has, Talks, Ends], false),
            (&[Begins, Talks, Has, Ends], false),
            // It began on the message, and said nothing.
            (&[Has, Begins, Ends], false),
            (&[Has, Ends, Begins, Ends], false),
        ] {
            assert_eq!(work(all, &ended).silent(), silent, "{all:?}");
        }
    }
}
