//! What the person is asked, and what becomes of the lines they type before,
//! under and after a question.

use std::time::Instant;

use anyhow::Result;

use super::handoff::{Delivery, Recipient};
use super::names::{Command, Target, addressed, command, quits, stops};
use super::output::Output;
use super::turn::Turn;
use super::undo::Plan;
use super::{Chat, Event, changes};

/// What a line typed before a question could be read is told.
pub(crate) const TOO_SOON: &str = "(typed before the question could be read: answer it again)";

/// What the person is asked: a yes or no to all but one, which is a choice.
pub(super) enum Asked {
    /// A hand-over shown to them, and the message that would follow it.
    Send(Recipient, Delivery),
    /// Lines typed for where the chat then did not move, to be taken by the
    /// agent in that slot, which works now.
    Here(usize, (String, Option<String>), Vec<String>),
    /// A message that begins with an `@` that names nobody, to be sent as it
    /// is to the agent in that slot, which works now; and that name.
    AsItIs(usize, String, String),
    /// Whether to require the provider's mode for an ordinary review request.
    Review(Target, String, Option<usize>),
    /// A message, the one of that entry, that an agent at the limit of its plan
    /// did not answer: which of the others goes on with it, if any, and whether
    /// that is to be a review.
    Instead(String, usize, Vec<Target>, bool),
    /// Files shown to them, to be put back as a snapshot has them.
    PutBack(Plan),
}

impl Asked {
    /// What the line that waits for the answer can say.
    pub(super) fn waits_for(&self) -> &'static str {
        match self {
            Self::Instead(..) => "a number, or no",
            _ => "yes or no",
        }
    }

    /// Whether `line` has something kept in the chat, or from whom, while a
    /// message is shown for a yes: what would go with that is another by then.
    fn is_changed_by(&self, line: &str) -> bool {
        let keeps = |command| {
            matches!(
                command,
                Command::Exclude | Command::Include | Command::Pin | Command::Unpin | Command::Note
            )
        };
        matches!(self, Self::Send(..)) && command(line).is_some_and(|(command, _)| keeps(command))
    }

    /// Whether `line` reads as an answer to it.
    fn is_answered_by(&self, line: &str) -> bool {
        let number = || line.trim().parse::<usize>().is_ok();
        yes_or_no(line).is_some() || matches!(self, Self::Instead(..)) && number()
    }
}

/// A question shown to the person, waiting for their yes.
pub(super) struct Pending {
    pub(super) asked: Asked,
    pub(super) shown: Instant,
}

/// A line of the person's, and when they typed it: none for a pipe's.
pub(super) struct Line {
    pub(super) text: String,
    pub(super) at: Option<Instant>,
}

/// What a line is to the question it came under.
pub(super) enum Meant {
    Answer,
    /// It was typed before the question could be read, and is a message.
    Message,
    /// It reads as an answer, but to nothing that could have been read.
    Neither,
}

/// A move asked for that did not happen. ⚠ What was typed behind it was for
/// where it led, not for the agent that stays.
pub(super) struct Astray {
    /// What the chat did not move to, as the person is told it.
    pub(super) wanted: String,
    /// Whether that was a model or a mode of the agent working here.
    pub(super) here: bool,
    pub(super) since: Instant,
}

/// A chat told to end.
#[derive(Clone, Copy)]
pub(super) enum Leaving {
    /// The person is asked whether to wait for what is going or stop it,
    /// since when.
    Asked(Instant),
    /// It ends once nothing is going.
    Soon,
    /// It ends as it stands: what is going does not stop as it is told to.
    Now,
}

impl Chat<'_> {
    /// Puts the lines that came while something else was waited for behind
    /// those already held, in the order they came.
    pub(super) fn gather(&mut self) {
        for event in std::mem::take(&mut self.deferred) {
            let line = match event {
                Event::Line(text) => Line { text, at: None },
                Event::Typed(text, at) => Line { text, at: Some(at) },
                event => {
                    self.deferred.push_back(event);
                    continue;
                }
            };
            if !line.text.trim().is_empty() {
                self.held.push_back(line);
            }
        }
    }

    /// The next line to take, nothing being in hand. What was typed before
    /// the question now shown waits for its answer, but for a word to leave and
    /// what changes that question, whatever that was typed behind.
    pub(super) fn next_line(&mut self) -> Option<Line> {
        let changes = |line: &Line| line.at.is_some() && self.changes_what_goes(&line.text);
        if let Some(at) = self.held.iter().position(changes) {
            return self.held.remove(at);
        }
        let waits = |line: &Line| line.at.is_some() && !quits(&line.text);
        let waits = self.pending.is_some() && self.held.front().is_some_and(waits);
        if waits { None } else { self.held.pop_front() }
    }

    /// Whether `line` changes what would go with the message shown for a yes. ⚠
    /// Held until that is answered, it would come too late: what it keeps from an
    /// agent has gone to it by then.
    fn changes_what_goes(&self, line: &str) -> bool {
        let pending = self.pending.as_ref();
        pending.is_some_and(|pending| pending.asked.is_changed_by(line))
    }

    /// Takes `line` as it comes: the answer to the question shown, where it
    /// is one, or a word to leave; else it waits until nothing is going.
    pub(super) fn typed(
        &mut self,
        screen: &mut Output<'_, '_>,
        turn: &mut Option<Turn>,
        line: Line,
    ) -> Result<()> {
        if let Some(Leaving::Asked(shown)) = self.leaving {
            return self.leave(screen, turn.as_mut(), &line, shown);
        }
        // A person is not kept waiting behind a turn to leave, nor for one
        // that was told to stop.
        if line.at.is_some() && quits(&line.text) {
            if turn.as_ref().is_some_and(|turn| turn.cancelling) && self.leaving.is_some() {
                self.leaving = Some(Leaving::Now);
                return Ok(());
            }
            return self.quit(screen, turn.is_some());
        }
        // As Ctrl-C does: only between turns is it about anything else.
        if line.at.is_some()
            && stops(&line.text)
            && let Some(turn) = turn.as_mut().filter(|turn| !turn.cancelling)
        {
            return self.stops(screen, turn);
        }
        if turn.is_none() && self.leaving.is_none() && self.changes_what_goes(&line.text) {
            *turn = self.take(screen, line)?;
            return Ok(());
        }
        let permission = turn.as_ref().and_then(|turn| turn.asks.front());
        let shown = match (permission, &self.pending) {
            (Some(ask), _) => ask.shown,
            // A pipe's line answers when its turn comes.
            (None, Some(pending)) => line.at.map(|_| pending.shown),
            (None, None) => None,
        };
        if let Some(shown) = shown {
            // Only the latest version can be answered. An answer to an
            // earlier one, like a yes just behind a command, is no message.
            let meant_for = match permission {
                Some(ask) => line.at >= ask.first_shown() && permits(&line.text),
                None => {
                    let asked = self.pending.as_ref().map(|pending| &pending.asked);
                    self.held.is_empty() && asked.is_some_and(|it| it.is_answered_by(&line.text))
                }
            };
            match screen.meant(&line, shown, meant_for)? {
                Meant::Message => {}
                Meant::Neither => return Ok(()),
                Meant::Answer => {
                    match turn.as_mut() {
                        Some(turn) => self.choose(screen, turn, 0, &line.text)?,
                        None => *turn = self.take(screen, line)?,
                    }
                    return Ok(());
                }
            }
        }
        if line.text.trim().is_empty() || shown.is_none() && self.answers_gone(screen, &line)? {
            return Ok(());
        }
        if self.leaving.is_some() {
            return screen.aside("(the chat is ending: nothing was sent)");
        }
        if turn.is_some() {
            screen.hint("(held until this turn ends)\n")?;
        } else if shown.is_some() {
            screen.hint("(held until you answer)\n")?;
        }
        self.held.push_back(line);
        Ok(())
    }

    /// Whether `line` does something with whichever agent works, the chat not
    /// having moved as `astray` tells: a message that names none does.
    fn acts_here(&self, astray: &Astray, line: &str) -> bool {
        // A model named says where to go: a number, and a mode, are of the
        // agent that was wanted, unless it is the one here.
        match command(line) {
            Some((Command::Model, pick)) => !astray.here && pick.parse::<usize>().is_ok(),
            Some((Command::Mode, pick)) => {
                // A choice bound to a different agent can only be refused.
                let (_, agent) = super::options::mode_pick(pick);
                !astray.here
                    && !pick.is_empty()
                    && agent.is_none_or(|id| self.slot_of(id) == Some(self.current))
            }
            Some(_) => false,
            None => match addressed(line) {
                Some((name, _)) => self.is_theirs(name),
                None => !self.leads_away(line),
            },
        }
    }

    /// Whether `line` was typed for where the chat then did not move. ⚠ It
    /// never goes to the agent that stayed unless the person says so: at a
    /// terminal they are asked, and what a pipe sends is dropped.
    pub(super) fn strayed(&mut self, screen: &mut Output<'_, '_>, line: &Line) -> Result<bool> {
        let Some(astray) = self.astray.take() else {
            return Ok(false);
        };
        self.gather();
        let since = astray.since;
        if line.at.is_some() && screen.settled(line, since) || !self.acts_here(&astray, &line.text)
        {
            self.astray = Some(astray);
            return Ok(false);
        }
        let (wanted, here) = (astray.wanted.clone(), self.here());
        if line.at.is_none() {
            screen.aside(&format!(
                "(not sent: {}. It was for {wanted}, and {here} works here; a line that \
                 names an agent goes on)",
                changes::quoted(&line.text)
            ))?;
            self.astray = Some(astray);
            return Ok(true);
        }
        let mut lines = vec![line.text.clone()];
        while let Some(next) = self.held.front()
            && !screen.settled(next, since)
            && self.acts_here(&astray, &next.text)
        {
            lines.extend(self.held.pop_front().map(|next| next.text));
        }
        self.astray = Some(astray);
        screen.preview(
            &format!("You typed this for {wanted}, and {here} works here:"),
            &lines.join("\n"),
        )?;
        self.ask_here(screen, lines)?;
        Ok(true)
    }

    /// The id of the mode the agent working now is in: two can have one name.
    fn mode_here(&self) -> Option<String> {
        let seat = self.seat(self.current).ok()?;
        seat.mode().map(str::to_owned)
    }

    /// Asks whether the agent working now is to have `lines`, in the mode it is in.
    fn ask_here(&mut self, screen: &mut Output<'_, '_>, lines: Vec<String>) -> Result<()> {
        let here = self.here();
        let question = format!("? Send it to {here}? yes sends it; no drops it");
        let here = (here, self.mode_here());
        self.ask(screen, &question, Asked::Here(self.current, here, lines))
    }

    /// Shows `question`, a yes or no to `asked`, and waits for the answer.
    pub(super) fn ask(
        &mut self,
        screen: &mut Output<'_, '_>,
        question: &str,
        asked: Asked,
    ) -> Result<()> {
        let shown = Instant::now();
        screen.stand(question)?;
        self.pending = Some(Pending { asked, shown });
        // ⚠ A yes typed right behind what asks is no message: an agent sent
        // it could take it for a yes to something of its own.
        let ahead = |line: &mut Line| line.at.is_some() && yes_or_no(&line.text).is_some();
        if self.held.pop_front_if(ahead).is_some() {
            screen.aside(TOO_SOON)?;
        }
        Ok(())
    }

    /// Whether `line` is the answer to a question that has gone meanwhile:
    /// the first one typed since that was shown, where it reads as one. It is
    /// said, however long ago that was, and goes to no agent.
    pub(super) fn answers_gone(
        &mut self,
        screen: &mut Output<'_, '_>,
        line: &Line,
    ) -> Result<bool> {
        let since = |shown: &mut Instant| line.at.is_none_or(|at| at >= *shown);
        if self.gone.take_if(since).is_none() || !permits(&line.text) {
            return Ok(false);
        }
        screen.aside(&format!(
            "(not sent: {}. The question it was for is gone)",
            changes::quoted(&line.text)
        ))?;
        Ok(true)
    }

    /// Keeps that the line just taken, one of those that ask for a yes, had
    /// nothing to ask, where it has not.
    pub(super) fn may_have_asked(&mut self) {
        self.unasked = self.pending.is_none().then(Instant::now);
    }

    /// Whether `line` is a yes or a no to what was not asked: one written
    /// right behind a line that then had nothing to ask. It is said, and goes
    /// to no agent, which could take it for a yes to something of its own.
    pub(super) fn answers_nothing(
        &mut self,
        screen: &mut Output<'_, '_>,
        line: &Line,
    ) -> Result<bool> {
        let Some(since) = self.unasked.take() else {
            return Ok(false);
        };
        let read = line.at.is_some() && screen.settled(line, since);
        if read || yes_or_no(&line.text).is_none() {
            return Ok(false);
        }
        screen.aside(&format!(
            "(not sent: {}. Nothing was asked)",
            changes::quoted(&line.text)
        ))?;
        Ok(true)
    }

    /// The person's answer to what was shown for a yes.
    pub(super) fn decide(
        &mut self,
        screen: &mut Output<'_, '_>,
        pending: Pending,
        line: Line,
    ) -> Result<Option<Turn>> {
        if self.edits(&pending.asked, &line.text) {
            self.edit(screen, pending.asked)?;
            return Ok(None);
        }
        if pending.asked.is_changed_by(&line.text) {
            return self.shown_anew(screen, pending.asked, line);
        }
        if matches!(pending.asked, Asked::Instead(..)) {
            return self.goes_on_with(screen, pending, &line);
        }
        let Some(yes) = yes_or_no(&line.text) else {
            screen.aside("(answer yes or no)")?;
            self.pending = Some(pending);
            return Ok(None);
        };
        screen.settle()?;
        match pending.asked {
            Asked::Send(recipient, delivery) => self.deliver(screen, recipient, delivery, yes),
            Asked::Here(_, here, lines) => {
                // ⚠ The yes was to another mode than it is in by now.
                if yes && here != (self.here(), self.mode_here()) {
                    self.ask_here(screen, lines)?;
                    return Ok(None);
                }
                if yes {
                    let at = Some(Instant::now());
                    for text in lines.into_iter().rev() {
                        self.held.push_front(Line { text, at });
                    }
                } else {
                    screen.note("(dropped: nothing was sent)")?;
                }
                Ok(None)
            }
            Asked::AsItIs(_, text, _) if yes => self.says(screen, &text),
            Asked::AsItIs(_, _, name) => {
                screen.note("(dropped: nothing was sent)")?;
                self.strays(name, false);
                Ok(None)
            }
            Asked::Review(target, message, again) => {
                self.go_review(screen, &target, (&message, again), yes)
            }
            Asked::Instead(..) => Ok(None),
            Asked::PutBack(plan) => {
                if yes {
                    self.put_back(screen, plan)?;
                } else {
                    screen.note("(no file was put back)")?;
                }
                Ok(None)
            }
        }
    }

    /// Ends the chat as `/quit` asks: once nothing is going, which a person
    /// at a terminal is asked whether to wait for or to stop. What was typed
    /// and not yet sent, or shown for a yes, is dropped, and said.
    pub(super) fn quit(&mut self, screen: &mut Output<'_, '_>, in_turn: bool) -> Result<()> {
        self.unsend(screen)?;
        // Nobody is left to answer once the input has closed.
        if !in_turn || self.input_closed {
            self.leaving = Some(Leaving::Soon);
            return Ok(());
        }
        self.leaving = Some(Leaving::Asked(Instant::now()));
        screen.asks_meanwhile(Some((
            "? Still going: this turn. wait ends the chat when that has finished; \
             stop stops it first",
            "wait or stop",
        )))
    }

    /// Drops what was shown for a yes, and what was typed and not yet sent,
    /// and says so.
    pub(super) fn unsend(&mut self, screen: &mut Output<'_, '_>) -> Result<()> {
        self.gather();
        let mut unsent = self.held.len() + usize::from(self.bound.take().is_some());
        self.held.clear();
        let asked = self.pending.take().map(|pending| pending.asked);
        if asked.is_some() {
            screen.settle()?;
        }
        if let Some(Asked::Send(_, delivery)) = &asked {
            screen.retire_proposal();
            delivery.dropped();
        }
        match asked {
            Some(Asked::Send(..) | Asked::AsItIs(..) | Asked::Review(..)) => {
                screen.aside("(the message shown for a yes was not sent)")?;
            }
            Some(Asked::PutBack(_)) => screen.aside("(no file was put back)")?,
            Some(Asked::Here(_, _, lines)) => unsent += lines.len(),
            // It was sent, and is in the record: that nobody goes on with it is
            // how it was.
            Some(Asked::Instead(..)) | None => {}
        }
        match unsent {
            0 => Ok(()),
            1 => screen.aside("(1 held message was not sent)"),
            n => screen.aside(&format!("({n} held messages were not sent)")),
        }
    }

    /// The person's answer to the quit question, shown since `shown`: `wait`
    /// lets what is going finish, and `stop` stops it as an interrupt would.
    /// The chat ends after either.
    fn leave(
        &mut self,
        screen: &mut Output<'_, '_>,
        turn: Option<&mut Turn>,
        line: &Line,
        shown: Instant,
    ) -> Result<()> {
        if !screen.settled(line, shown) {
            return screen.aside(TOO_SOON);
        }
        let stop = match line.text.trim().to_ascii_lowercase().as_str() {
            "w" | "wait" => false,
            "s" | "stop" => true,
            _ => return screen.aside("(answer wait or stop)"),
        };
        screen.asks_meanwhile(None)?;
        self.leaving = Some(Leaving::Soon);
        if !stop {
            return screen.aside("(the chat ends after this turn)");
        }
        if let Some(turn) = turn.filter(|turn| !turn.cancelling) {
            self.cancel(screen, turn)?;
            turn.interrupted = true;
        }
        screen.aside("(stopping this turn; the chat ends after. /quit again ends it now)")
    }
}

/// The yes or no `line` is; none when it is neither.
pub(super) fn yes_or_no(line: &str) -> Option<bool> {
    match line.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Some(true),
        "n" | "no" => Some(false),
        _ => None,
    }
}

/// Whether `line` reads as the answer to a question of the chat's.
pub(super) fn answers(line: &str) -> bool {
    let leaves = ["w", "wait", "s", "stop"];
    permits(line) || leaves.contains(&line.trim().to_ascii_lowercase().as_str())
}

/// Whether `line` reads as the answer to a permission request.
pub(super) fn permits(line: &str) -> bool {
    let line = line.trim().to_ascii_lowercase();
    let number = line.strip_prefix("yes ").unwrap_or(&line).trim();
    yes_or_no(&line).is_some()
        || number.parse::<usize>().is_ok()
        || ["a", "always"].contains(&line.as_str())
}
