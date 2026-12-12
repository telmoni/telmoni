//! Leaving the chat or a turn: what is still going, and what is stopped.

use std::time::Instant;

use anyhow::Result;

use super::screen::Screen;
use super::{Asked, Beside, Chat, TOO_SOON, Turn, check, evals, not_discarded};
use crate::acp;

/// A chat told to end.
#[derive(Clone, Copy)]
pub(super) enum Leaving {
    /// The person is asked whether to wait for what is going or stop it,
    /// since when.
    Asked(Instant),
    /// It ends once nothing is going.
    Soon,
}

/// Whether `line` is the command that ends the chat, under either name.
pub(super) fn quits(line: &str) -> bool {
    matches!(line.trim(), "/quit" | "/exit")
}

impl Chat<'_> {
    /// What is still going: the check or the turn in hand, and each review
    /// and run at work beside it.
    fn going(&self, in_turn: bool) -> String {
        // A check is its checker's looks and the turn between them.
        let look = self.check.as_ref().and_then(check::Check::look);
        let reviews = self.runs.iter().enumerate();
        let reviews = reviews
            .filter(|(index, one)| one.busy() && Some(index + 1) != look)
            .map(|(index, one)| format!("{} #{}", one.kind(), index + 1));
        let first = match &self.check {
            Some(_) => Some("this check".to_owned()),
            None => in_turn.then(|| "this turn".to_owned()),
        };
        first
            .into_iter()
            .chain(reviews)
            .chain(self.evals_testing())
            .collect::<Vec<_>>()
            .join(" and ")
    }

    /// Whether a review or a run is at work beside the chat, or tests are.
    pub(super) fn beside_busy(&self) -> bool {
        self.runs.iter().any(Beside::busy) || self.evals.iter().any(evals::Eval::testing)
    }

    /// Ends the chat as `/quit` asks: once nothing is going, which a person
    /// at a terminal is asked whether to wait for or to stop. What was typed
    /// and not yet sent, or shown for a yes, is dropped, and said.
    pub(super) fn quit(&mut self, screen: &mut Screen<'_, '_>, in_turn: bool) -> Result<()> {
        self.review_approval = None;
        match self.pending.take().map(|pending| pending.asked) {
            Some(Asked::Send { .. }) => {
                screen.aside("(the message shown for a yes was not sent)")?;
            }
            Some(Asked::PutBack(_)) => screen.aside("(no file was put back)")?,
            Some(Asked::Keep(_)) => screen.aside("(nothing was kept)")?,
            Some(Asked::Discard(ids)) => screen.aside(&not_discarded(&ids))?,
            None => {}
        }
        // A check that waited on that question ends with it.
        self.check_sent(screen, in_turn)?;
        self.unsend(screen)?;
        let going = self.going(in_turn);
        // Nobody is left to answer once the input has closed.
        if going.is_empty() || self.input_closed {
            self.leaving = Some(Leaving::Soon);
            return Ok(());
        }
        screen.aside(&format!(
            "? Still going: {going}. wait ends the chat when that has finished; \
             stop stops it first"
        ))?;
        self.leaving = Some(Leaving::Asked(Instant::now()));
        Ok(())
    }

    /// Drops what was typed and not yet sent, and says how much.
    pub(super) fn unsend(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        // One waits for a change of model as much as behind a turn.
        let unsent = self.held.len() + usize::from(self.after_change.take().is_some());
        self.held.clear();
        if unsent > 0 {
            let were = if unsent == 1 {
                "message was"
            } else {
                "messages were"
            };
            screen.aside(&format!("({unsent} held {were} not sent)"))?;
        }
        Ok(())
    }

    /// The person's answer to the quit question: `wait` lets what is going
    /// finish, and `stop` stops it as an interrupt and `/stop` would. The
    /// chat ends after either.
    pub(super) fn leave(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: Option<&mut Turn>,
        line: &str,
    ) -> Result<()> {
        let Some(Leaving::Asked(shown)) = self.leaving else {
            return Ok(());
        };
        if shown.elapsed() < screen.settle {
            return screen.aside(TOO_SOON);
        }
        let stop = match line.trim().to_ascii_lowercase().as_str() {
            "w" | "wait" => false,
            "s" | "stop" => true,
            _ => return screen.aside("(answer wait or stop)"),
        };
        self.leaving = Some(Leaving::Soon);
        let going = self.going(turn.is_some());
        if !stop {
            return screen.aside(&format!("(the chat ends after {going})"));
        }
        if let Some(turn) = turn.filter(|turn| !turn.cancelling) {
            self.cancel(turn)?;
        }
        for run in &mut self.runs {
            run.stop();
        }
        for eval in &self.evals {
            eval.stop();
        }
        screen.aside(&format!("(stopping {going}; the chat ends after)"))
    }

    /// Tells its agent to stop `turn`, refusing what it has asked: the turn
    /// ends when the agent says it has.
    pub(super) fn cancel(&mut self, turn: &mut Turn) -> Result<()> {
        turn.cancelling = true;
        let session = self.seat(turn.slot)?.session.clone();
        let agent = self.agent(turn.slot)?;
        agent.notify(acp::cancel(&session))?;
        turn.refuse_all(agent)
    }
}
