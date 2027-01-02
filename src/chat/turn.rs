//! One message and what its agent does with it, from its sending to what is
//! kept of it.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::{Value, json};

use super::files::{Account, Edit, all_saved, saved};
use super::handoff::{Delivery, Stage};
use super::names::stops;
use super::notes::Found;
use super::output::Output;
use super::permission::Ask;
use super::questions::Leaving;
use super::record::{Entry, millis, now, told, with, with_through};
use super::replies::Messages;
use super::seats::{Seat, Standing};
use super::usage::count;
use super::{Chat, ENDED, Event, UPDATE};
use crate::acp::event::{Call, Source, Status, Stop, Tokens, ToolCall, Usage};
use crate::acp::{AgentEvent, Incoming, Left, Process, RpcError, Work, text, went_to_work};
use crate::tui::Handoff;

/// How long an agent is listened to after the answer that ends its turn, for
/// an update sent just behind it, and how long at most.
const QUIET: Duration = Duration::from_millis(50);
const LINGER: Duration = Duration::from_secs(1);

/// How long an agent has to begin on a message it has taken, where the work it
/// has just ended may have been on something else, or was never begun.
const BEGINS: Duration = Duration::from_secs(1);

/// The same where it has said nothing at all since: it is hardly done.
const SILENT: Duration = Duration::from_secs(5);

/// The most times a tool call's changes are kept as it said them.
const TIMES: usize = 4;

/// What became of a wait for an agent to begin on its message.
enum Waited {
    /// It goes to work, or is yet to: the turn goes on.
    Begins,
    /// The person stopped the turn meanwhile.
    Stopped,
    /// It did nothing more.
    Rests,
}

/// One prompt and what the agent does with it.
pub(super) struct Turn {
    /// The slot of the agent it is with.
    pub(super) slot: usize,
    /// Which of the person's messages in this chat it is on, from one.
    pub(super) number: usize,
    /// The request its message was sent under.
    request: u64,
    /// Its agent's work, where the answer to the message does not end the
    /// turn: that and the end of the work on it then come each by itself, in
    /// either order.
    work: Option<Work>,
    /// Which entry of the record its message is.
    entry: usize,
    /// How the agent stood before it was sent that, whether it was caught up
    /// with it, and whether the person changed what caught it up.
    stood: Standing,
    caught_up: bool,
    changed: bool,
    pending_handoff: bool,
    /// The pending screen row, even when recording failed.
    disclosure: Option<usize>,
    /// Whether the agent has begun on it: it then has what it was sent.
    pub(super) begun: bool,
    pub(super) cancelling: bool,
    /// An automatic stop on losing review mode is not a first Ctrl-C.
    pub(super) interrupted: bool,
    /// Whether what its agent has yet to say is only kept.
    pub(super) undrawn: bool,
    /// Permission requests waiting for the person: the first is the one
    /// shown, when one of this turn's is.
    pub(super) asks: VecDeque<Ask>,
    /// What the agent has said in it.
    said: Messages,
    /// Its tool calls that said they change files, in the order they began.
    calls: Vec<Reported>,
    /// Those that have begun and are not done, each with whose it is.
    going: Vec<(Source, Arc<Call>)>,
    /// What its agent has said its model calls used, added up; and what the
    /// answer that ended it said it used in all.
    used: Option<Tokens>,
    in_all: Option<Tokens>,
}

/// The changes to files a tool call has said it makes.
struct Reported {
    /// The session it is of, and its id there.
    session: Arc<str>,
    call: String,
    /// What they are, each time it said so: the last is what it says now.
    said: Vec<Vec<Edit>>,
    /// Whether it still says so: what it shows can be taken back.
    stands: bool,
    /// The files it says it is about, one it renames by both names.
    about: Vec<String>,
    /// Whether it said that it is done.
    done: bool,
}

impl Reported {
    /// Keeps `edits` as what its changes are now. ⚠ Beside what it said
    /// before, but for that by halves until it was `done`: how it shows a
    /// change can be further from what it made than how it was asked for it.
    fn say(&mut self, edits: Vec<Edit>, done: bool) {
        let halves = |said: &Vec<Edit>| {
            let mut pairs = said.iter().zip(&edits);
            !done && said.len() <= edits.len() && pairs.all(|(half, whole)| half.begins(whole))
        };
        if self
            .said
            .last()
            .is_some_and(|said| *said == edits || halves(said))
        {
            self.said.pop();
        }
        if self.said.len() >= TIMES {
            self.said.remove(0);
        }
        self.said.push(edits);
    }
}

impl Turn {
    /// Whether the answer to its message, sent under `id`, is yet to come.
    pub(super) fn awaits(&self, id: u64) -> bool {
        self.request == id && self.work.as_ref().is_none_or(Work::unanswered)
    }

    /// Takes the word, `update`, that its agent's session `begins` to work, or
    /// ends.
    pub(super) fn state(&mut self, begins: bool, update: &Value) {
        if let Some(work) = &mut self.work {
            work.state(begins, update);
        }
    }

    /// The files in `cwd` its agent said it changed, but for those that the
    /// `account` of what changed says it did not; and those its calls were about
    /// that were renamed.
    fn files(&self, account: Option<&Account>, cwd: &Path) -> Vec<String> {
        let mut files: Vec<String> = Vec::new();
        for call in &self.calls {
            let done = call.done && call.stands;
            let made = |name: &&String| account.map_or(done, |all| all.made(cwd, name, done));
            let renamed = |name: &&String| account.is_some_and(|all| all.renamed_from(cwd, name));
            let edited = call.said.last().into_iter().flatten();
            let edited = edited.map(|edit| &edit.path).filter(made);
            for name in edited.chain(call.about.iter().filter(renamed)) {
                if !files.contains(name) {
                    files.push(name.clone());
                }
            }
        }
        files
    }

    /// Keeps `call`, of `source`, as it now is: one that `begins`, or what a
    /// request to allow it says it would change. ⚠ One given up said no more
    /// itself: what it said by then stands.
    pub(super) fn called(&mut self, source: &Source, call: &Call, begins: bool) {
        // ⚠ What it prints meanwhile parts nothing that is said around it:
        // that is drawn with its end.
        if begins || call.is_done() {
            self.said.breaks();
        }
        if call.status.is_undone() && !call.is_given_up() {
            self.unmade(&source.session, &call.id);
            return;
        }
        // What it asks to make counts until that is refused. One of no file it
        // names cannot be told from any other.
        let edits = call.would_make().into_iter().filter_map(|change| {
            Some(Edit {
                path: change.path.clone()?,
                old: change.old_text.clone(),
                new: change.new_text.clone().unwrap_or_default(),
            })
        });
        let edits: Vec<Edit> = edits.collect();
        let about = call.locations.iter().map(|at| at.path.clone()).collect();
        let done = call.status == Status::Completed;
        // The word that a call has begun is of another than one that is done.
        let its = |held: &&mut Reported| {
            held.session == source.session && held.call == call.id && !(begins && held.done)
        };
        match self.calls.iter_mut().rev().find(its) {
            Some(held) => {
                held.done |= done;
                held.stands = !edits.is_empty();
                if held.stands {
                    held.say(edits, held.done);
                }
                held.about = about;
            }
            None if edits.is_empty() => {}
            None => self.calls.push(Reported {
                session: Arc::clone(&source.session),
                call: call.id.clone(),
                said: vec![edits],
                stands: true,
                about,
                done,
            }),
        }
    }

    /// Keeps `call`, of `source`, as one that has begun, until it is done: as it
    /// was last told of, or asked for.
    pub(super) fn goes_on(&mut self, source: &Source, call: &Arc<Call>) {
        let its = |held: &(Source, Arc<Call>)| held.0 == *source && held.1.id == call.id;
        self.going.retain(|held| !its(held));
        if call.has_begun() && !call.is_done() {
            self.going.push((source.clone(), Arc::clone(call)));
        }
    }

    /// The call `id` of `session` is not to be made, or was not: what it said
    /// it changes is no change.
    pub(super) fn unmade(&mut self, session: &str, id: &str) {
        let its = |held: &Reported| *held.session == *session && held.call == id;
        self.calls.retain(|held| held.done || !its(held));
    }

    /// Keeps what `event`, of `source`, adds to the turn's record: what its
    /// `own` agent says, not one that this has started, and the files that
    /// either says it changes.
    pub(super) fn heard(&mut self, source: &Source, event: &AgentEvent, own: bool) {
        match event {
            AgentEvent::Text(message) if own => {
                self.said.hear(message, false);
            }
            AgentEvent::ToolCall(ToolCall { begins, call }) => {
                self.goes_on(source, call);
                self.called(source, call, *begins);
            }
            AgentEvent::Agent(started) if started.status.is_over() => self.said.breaks(),
            _ => {}
        }
        if !matches!(event, AgentEvent::Usage(_) | AgentEvent::Background(_)) {
            self.begun = true;
        }
        // ⚠ Only what is kept as its answer says that it answers: a call can
        // be of work it has going beside its turns, and an agent it started
        // speaks for itself.
        if own
            && matches!(event, AgentEvent::Text(_))
            && let Some(work) = &mut self.work
        {
            work.says();
        }
    }

    /// Counts `tokens`, which a model call of its agent's, or of one that this
    /// has started, has used meanwhile.
    pub(super) fn uses(&mut self, tokens: Tokens) {
        self.used.get_or_insert_default().add(tokens);
    }

    /// Takes `update`, of its agent's own session: which of the person's
    /// messages it says it is on. ⚠ It is no word that the agent has begun on
    /// this one. Only what was read of an update, and is part of this turn,
    /// says so: one of a kind this chat does not know, or that nobody can
    /// read, may be about anything, and would hide a session that is gone.
    pub(super) fn updated(&mut self, update: &Value) {
        if let Some(work) = &mut self.work {
            work.heard(update);
        }
    }

    /// Whether its agent has the message: by its answer, where that says so
    /// and no more, else by having begun on it.
    fn received(&self) -> bool {
        self.work.as_ref().map_or(self.begun, Work::received)
    }

    /// When an answer could first have been typed, even before a change.
    fn first_asked(&self) -> Option<Instant> {
        self.asks.front()?.first_shown()
    }
}

impl Chat<'_> {
    /// Sends `delivery` to the agent in `slot`, and makes it the one working
    /// now.
    pub(super) fn prompt(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        delivery: Delivery,
    ) -> Result<Option<Turn>> {
        let handoff = delivery.journaled;
        if self.shutting_down(screen) {
            return self.declined(screen, slot, handoff);
        }
        let seat = self.seat(slot)?;
        if !self.review_ready(seat) {
            screen.aside("(nothing was sent. The provider no longer confirms review mode.)")?;
            return self.declined(screen, slot, handoff);
        }
        let (id, title, signed, session, stood) = (
            seat.id.clone(),
            seat.title.clone(),
            seat.signed(),
            seat.session.id().to_string(),
            seat.standing.clone(),
        );
        if handoff {
            let sending = self.record.mark(Stage::Sending);
            if !self.journal_ready(screen, slot, sending)? {
                return Ok(None);
            }
        }
        let moved = delivery.moved || slot != self.current;
        self.select(slot);
        // One that stopped was there only until another had its place.
        self.seats.retain(|seat| !seat.stopped);
        let hand_over = delivery.hand_over.as_deref();
        let caught_up = hand_over.map(|text| count(text.chars().count() as u64));
        let notice = match (moved, caught_up) {
            (true, None) => Some(format!("(now {signed})")),
            (true, Some(sent)) => Some(format!(
                "(now {signed}; sent {sent} characters to catch it up)"
            )),
            (false, Some(sent)) => Some(format!(
                "({title} was sent {sent} characters to catch it up)"
            )),
            (false, None) => None,
        };
        // ⚠ Nothing else goes with the message: the person is shown the one, and
        // the other is theirs.
        let sent = hand_over.into_iter().chain([delivery.message.as_str()]);
        let block = |text: &str| json!({ "type": "text", "text": text });
        let prompt: Vec<Value> = sent.map(block).collect();
        let disclosure = screen
            .live
            .filter(|_| handoff || moved || hand_over.is_some())
            .map(|live| {
                let sent = Handoff::new(
                    &id,
                    &signed,
                    hand_over,
                    &delivery.message,
                    delivery.changed,
                    delivery.shared.summary(),
                );
                (live, sent)
            });
        let index = self.record.entries.len();
        // ⚠ Whoever sends has just looked at the files: the turn's changes
        // are counted from that snapshot.
        let seen = self.files.quiet();
        let row = json!({ "by": "developer", "to": id, "text": delivery.message });
        let row = with(row, "snapshot", seen);
        let row = with(row, "notes", self.files.noted(seen));
        let row = with(row, "began", seen.map(|_| millis()));
        let row = with(row, "review", self.reviews(&id).then_some(true));
        let row = with(row, "attempt", self.record.attempt(handoff, index));
        let row = with_through(row, index, delivery.context_through);
        self.files.heed(&row);
        self.shows(screen);
        if let Some(live) = screen.live {
            live.begin(&id, &title, &delivery.message);
        }
        let entry = Entry::Developer {
            to: title,
            text: delivery.message,
        };
        let (row, kept) = self.with_kept(row, entry.text(), &entry);
        // ⚠ Sent once more, it is kept from whom it was: that is written first,
        // so that nothing cut short leaves it open to them.
        let as_before = delivery
            .again
            .and_then(|of| self.kept_as(index + 1, of + 1));
        self.record.push(entry, row);
        let messages = self.record.entries.iter();
        let messages = messages.filter(|entry| matches!(entry, Entry::Developer { .. }));
        let number = messages.count();
        let source = self.source(slot, Arc::from(session.as_str()), Some(number))?;
        screen.begin_turn(&source);
        let seat = self.seat_mut(slot)?;
        if let Some(through) = delivery.context_through {
            seat.standing.trusted = true;
            seat.standing.seen.caught_up(through, delivery.held_back);
        }
        seat.standing.seen.spoke(index);
        // ⚠ Kept before it goes: where this program is ended in the turn, no
        // later row says what is in the session.
        let unsure = stood.clone().unsure(&seat.standing.seen, delivery.changed);
        self.keep_session(slot, unsure);
        // What it was let have with this it may look up from here on. ⚠ One that
        // cannot be written holds less than that, and no more.
        let _ = self.share(&id);
        // Recording and writing the shared copy can take time. Check again
        // before giving the agent the prompt.
        if self.shutting_down(screen) {
            return self.declined(screen, slot, handoff);
        }
        let seat = self.seat_mut(slot)?;
        let request = seat.agent.request(
            "session/prompt",
            json!({ "sessionId": session, "prompt": prompt }),
        );
        (seat.stop_owed, seat.had_turn) = (false, true);
        let work = seat.session.turn(number);
        let title = seat.title.clone();
        let disclosure = disclosure.map(|(live, sent)| live.sent(sent));
        if disclosure.is_none()
            && let Some(line) = notice
        {
            screen.note(&line)?;
        }
        if let Some(line) = as_before {
            screen.aside(&line)?;
        }
        self.tell_kept(screen, &kept)?;
        if delivery.context_through.is_none() {
            screen.note(&format!(
                "(a command of {title}'s own goes alone: what {title} missed goes with your \
                 next message)"
            ))?;
        }
        Ok(Some(Turn {
            slot,
            number,
            request,
            work,
            entry: index,
            stood,
            caught_up: delivery.hand_over.is_some(),
            changed: delivery.changed,
            pending_handoff: handoff,
            disclosure,
            begun: false,
            cancelling: false,
            interrupted: false,
            undrawn: false,
            asks: VecDeque::new(),
            said: Messages::default(),
            calls: Vec::new(),
            going: Vec::new(),
            used: None,
            in_all: None,
        }))
    }

    /// Ctrl-C stops the turn. Only an answer to the pending /quit question
    /// also asks to leave when the agent stops.
    fn interrupted(&mut self, screen: &mut Output<'_, '_>, turn: &mut Turn) -> Result<()> {
        turn.interrupted = true;
        if matches!(self.leaving, Some(Leaving::Asked(_))) {
            self.leaving = None;
            screen.asks_meanwhile(None)?;
        }
        Ok(())
    }

    /// Has `turn` stopped as the person asks for that, which is said.
    pub(super) fn stops(&mut self, screen: &mut Output<'_, '_>, turn: &mut Turn) -> Result<()> {
        if !turn.cancelling {
            self.cancel(screen, turn)?;
        }
        self.interrupted(screen, turn)?;
        screen.ends_next();
        screen.note("(stopping this turn; interrupt again to end the chat)")
    }

    /// Tells its agent to stop `turn`, refusing what it has asked: the turn
    /// ends when the agent says it has. By the protocol its calls that are not
    /// over are given up at once.
    pub(super) fn cancel(&mut self, screen: &mut Output<'_, '_>, turn: &mut Turn) -> Result<()> {
        turn.cancelling = true;
        self.gone = turn.first_asked().or(self.gone);
        let seat = self.seat_mut(turn.slot)?;
        seat.stop();
        let given_up = seat.session.settle(Left::Stopped);
        let refused = self.refuse_all(screen, turn);
        self.reports(turn.slot, given_up)?;
        refused
    }

    /// Ends `turn` as the chat ends, for `why`. ⚠ Every agent is stopped
    /// first, so that what is kept of the files is how they were left. What
    /// is still to be drawn is not waited for: there can be much of it.
    pub(super) fn cut(
        &mut self,
        screen: &mut Output<'_, '_>,
        mut turn: Turn,
        why: &str,
    ) -> Result<()> {
        turn.undrawn = why == ENDED;
        Process::stop_all(self.seats.iter_mut().map(|seat| &mut seat.agent));
        self.gone(turn.slot)?;
        self.over(screen, turn, Err(RpcError::unanswered(why)))
    }

    /// Takes the answer to the message of `turn`, which ends it where its
    /// agent tells of no work apart from that. ⚠ Where one does, whether it has
    /// the message is kept at once: it may stop before it says any more.
    pub(super) fn prompt_answer(
        &mut self,
        screen: &mut Output<'_, '_>,
        mut turn: Turn,
        result: Result<Value, RpcError>,
    ) -> Result<Option<Turn>> {
        let Some(work) = &mut turn.work else {
            let ended = result.and_then(|answer| {
                // ⚠ The published protocol has no such field. A draft had it, and
                // agents still send it to a client that did not ask for what took
                // its place.
                turn.in_all = Tokens::read(&answer["usage"]);
                // ⚠ The protocol has an agent say how a turn ended: without
                // that nothing says it took the message.
                let said = text(&answer, "stopReason").map(Stop::read);
                said.ok_or_else(|| RpcError::unanswered("the agent did not say how it ended"))
            });
            self.over(screen, turn, ended)?;
            return Ok(None);
        };
        let received = work.answered(result);
        if let (Some(live), Some(at)) = (screen.live, turn.disclosure.take()) {
            live.delivered(at, received);
        }
        if std::mem::take(&mut turn.pending_handoff) {
            match received {
                Some(true) => self.mark_delivery(screen, Stage::Received)?,
                Some(false) => self.mark_delivery(screen, Stage::Rejected)?,
                None => {}
            }
        }
        Ok(Some(turn))
    }

    /// Ends `turn` where its agent tells of its work apart from the answer to
    /// its message, and rests with that answered. ⚠ Where the work that ended
    /// may have been on something else, or none was begun, only once the agent
    /// begins on nothing more.
    pub(super) fn may_end(
        &mut self,
        screen: &mut Output<'_, '_>,
        turn: &mut Option<Turn>,
    ) -> Result<()> {
        loop {
            let Some(active) = turn.as_mut() else {
                return Ok(());
            };
            let busy = self.seat(active.slot)?.session.busy();
            let work = active.work.as_ref();
            let over = work.and_then(|work| work.over(busy, active.cancelling));
            let Some((ended, sure)) = over else {
                return Ok(());
            };
            if !sure {
                match self.begins(screen, active)? {
                    Waited::Begins => return Ok(()),
                    // How it ends is another by that.
                    Waited::Stopped => continue,
                    Waited::Rests => {}
                }
            }
            // ⚠ Told to stop while it rested, it had nothing to stop: where it
            // goes to work on that message once the turn is over, it is told
            // again.
            let owed = !sure && active.cancelling;
            self.seat_mut(active.slot)?.stop_owed = owed;
            return match turn.take() {
                Some(over) => self.over(screen, over, ended),
                None => Ok(()),
            };
        }
    }

    /// Waits a moment for the agent of `turn` to go to work, or to say where
    /// the message stands that it is yet to work on: what comes by then is
    /// taken after, in its turn. ⚠ Pressed to stop meanwhile, or typing the
    /// word for that, the person stops this turn like any other: its agent
    /// may be about to begin, and is told. Kept for after, the word would
    /// find the turn over, and be about something else.
    fn begins(&mut self, screen: &mut Output<'_, '_>, turn: &mut Turn) -> Result<Waited> {
        let silent = turn.work.as_ref().is_some_and(Work::silent) && !turn.cancelling;
        let until = Instant::now() + if silent { SILENT } else { BEGINS };
        let stops_it = |event: &Event| match event {
            Event::Interrupt => true,
            Event::Typed(line, _) => stops(line),
            _ => false,
        };
        let mut heard = 0;
        loop {
            while let Some(event) = self.deferred.get(heard) {
                match event {
                    Event::Agent(slot, Incoming::Closed) if *slot == turn.slot => {
                        return Ok(Waited::Rests);
                    }
                    Event::Agent(slot, Incoming::Notification { method, params })
                        if *slot == turn.slot && method == UPDATE && self.goes_on(turn, params) =>
                    {
                        return Ok(Waited::Begins);
                    }
                    Event::Gone => {
                        self.leaving = Some(Leaving::Now);
                        return Ok(Waited::Rests);
                    }
                    event if !turn.interrupted && stops_it(event) => {
                        self.deferred.remove(heard);
                        self.stops(screen, turn)?;
                        return Ok(Waited::Stopped);
                    }
                    // Pressed again, it is to end the chat.
                    Event::Interrupt => {
                        self.leaving = Some(Leaving::Now);
                        return Ok(Waited::Rests);
                    }
                    _ => heard += 1,
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            match self.receive(screen, left) {
                Ok(event) => self.deferred.push_back(event),
                Err(_) => return Ok(Waited::Rests),
            }
        }
    }

    /// Whether `params`, of an update of the agent of `turn`, say that the
    /// turn goes on: its own session went to work, or tells where the message
    /// stands.
    fn goes_on(&self, turn: &Turn, params: &Value) -> bool {
        let own = |seat: &Seat| seat.session.is_its(params);
        let update = &params["update"];
        let places = || turn.work.as_ref().is_some_and(|work| work.places(update));
        self.seat(turn.slot).is_ok_and(own) && (went_to_work(update) || places())
    }

    fn mark_delivery(&mut self, screen: &mut Output<'_, '_>, stage: Stage) -> Result<()> {
        if self.record.mark(stage).is_err() {
            screen
                .aside("(the agent answered, but its response could not be saved for recovery)")?;
        }
        Ok(())
    }

    /// Ends `turn` with `result`: how its agent said it ended, or why there is
    /// no such word.
    pub(super) fn over(
        &mut self,
        screen: &mut Output<'_, '_>,
        mut turn: Turn,
        mut result: Result<Stop, RpcError>,
    ) -> Result<()> {
        let (slot, entry) = (turn.slot, turn.entry);
        // ⚠ One that has the message found its session: what is not found
        // after that is something else.
        if !turn.received() {
            self.heed(slot, &result);
        }
        let failed = result.is_err();
        if turn.cancelling && result.as_ref().is_err_and(|why| why.code.is_some()) {
            // One that fails on being told to stop has stopped.
            result = Ok(Stop::Cancelled);
        }
        let unknown = result.as_ref().is_err_and(|why| why.code.is_none());
        if let (Some(live), Some(at)) = (screen.live, turn.disclosure) {
            live.delivered(at, (!unknown).then_some(result.is_ok()));
        }
        if turn.pending_handoff && !unknown {
            let stage = if result.is_ok() {
                Stage::Received
            } else {
                Stage::Rejected
            };
            self.mark_delivery(screen, stage)?;
        }
        let closed = self.close(screen, &mut turn, &result);
        let after = self.snapshot(screen);
        let review = self.files.begun.clone().filter(|begun| begun.review);
        let seen = after.as_ref().ok().and_then(Option::as_deref);
        let (changed, kept) = self.ended(&turn, &result, seen);
        self.replies(screen);
        let used = turn.used;
        self.stood(turn, failed, &result);
        let after = closed.and(after)?;
        if let Some(review) = review {
            let title = self.seat(slot)?.title.clone();
            self.reviewed(screen, &title, &review, after.as_deref())?;
        }
        self.missed(screen)?;
        self.tell_kept(screen, &kept)?;
        self.shared_again(screen)?;
        if let Some(line) = self.back_after(&result) {
            screen.note(&line)?;
        }
        if let Some(change) = self.record.change.as_ref().filter(|_| unknown)
            && change.unknown()
        {
            screen.aside(&change.summary())?;
        }
        if let Some(line) = changed {
            screen.hint(&format!("{line}\n"))?;
        }
        if let Some(line) = self.turn_used(slot, used, now()) {
            screen.hint(&format!("{line}\n"))?;
        }
        self.at_limit(screen, slot, &result, entry)
    }

    /// Draws the end of `turn`, `result` being how that came: with it goes
    /// whatever that had asked. All of it is heard, also where it can no
    /// longer be drawn.
    fn close(
        &mut self,
        screen: &mut Output<'_, '_>,
        turn: &mut Turn,
        result: &Result<Stop, RpcError>,
    ) -> Result<()> {
        let seat = self.seat(turn.slot)?;
        let keeps_refused = seat.protocol.keeps_refused();
        let title = seat.title.clone();
        let mut said = Ok(());
        let asked = turn.first_asked();
        if asked.is_some() {
            said = screen.aside(&format!(
                "(the question above is gone: {title}'s turn ended before your answer)"
            ));
        }
        let refused = self.refuse_all(screen, turn);
        // ⚠ Its answer may be on its way: it is no message to any agent.
        self.gone = asked.or(self.gone);
        // What an agent says in its turn comes before the word that it rests.
        let heard = if turn.work.is_none() {
            self.last_words(screen, turn)
        } else {
            Ok(())
        };
        let source = self.source_of(turn)?;
        // A late model call still takes precedence over what it says in all.
        if turn.used.is_none()
            && let Some(tokens) = turn.in_all
        {
            turn.used = Some(tokens);
            self.report(&source, &AgentEvent::Usage(Usage::Tokens(tokens)));
        }
        let seat = self.seat_mut(turn.slot)?;
        let given_up = match result {
            Ok(Stop::Cancelled) => seat.session.settle(Left::Stopped),
            Ok(_) => Vec::new(),
            Err(_) => seat.session.settle(Left::Failed),
        };

        seat.session.rests();
        let goes_on = seat.session.background();
        let named = seat.leaves_going();
        seat.beside.said(&named);
        seat.beside.lets_be_only(&named);
        self.reports(turn.slot, given_up)?;
        self.report(&source, &AgentEvent::TurnEnded(result.clone()));
        let ended = screen.end_turn(&source, result, keeps_refused, &title, &goes_on, &named);
        let mut going = turn.going.iter();
        let left = going.try_for_each(|(source, call)| screen.leaves(source, call, &title));
        said.and(refused).and(heard).and(ended).and(left)
    }

    /// Hears what the agent of `turn` says just behind the answer that ended
    /// it, until it is quiet: what others say keeps its turn.
    fn last_words(&mut self, screen: &mut Output<'_, '_>, turn: &mut Turn) -> Result<()> {
        let until = Instant::now() + LINGER;
        let mut drawn = Ok(());
        let mut later = VecDeque::new();
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let event = match self.deferred.pop_front() {
                Some(event) => event,
                None if left.is_zero() => break,
                None => match self.receive(screen, left.min(QUIET)) {
                    Ok(event) => event,
                    Err(_) => break,
                },
            };
            match event {
                Event::Agent(slot, Incoming::Notification { method, params })
                    if slot == turn.slot && method == UPDATE =>
                {
                    let now = self.update(screen, Some(turn), slot, &params);
                    drawn = drawn.and(now.map(|_| ()));
                }
                Event::Gone => {
                    self.leaving = Some(Leaving::Now);
                    break;
                }
                // The agent has answered, but the screen can still say Working.
                Event::Interrupt if !turn.undrawn => {
                    if turn.interrupted || screen.interrupt()? {
                        self.leaving = Some(Leaving::Now);
                        break;
                    }
                    self.interrupted(screen, turn)?;
                }
                event => later.push_back(event),
            }
        }
        later.append(&mut self.deferred);
        self.deferred = later;
        drawn
    }

    /// Settles what the agent of `turn`, which has ended with `result` and
    /// whose answer is the last entry recorded, now knows of the chat.
    fn stood(&mut self, turn: Turn, failed: bool, result: &Result<Stop, RpcError>) {
        let index = self.record.entries.len().saturating_sub(1);
        let unreported = matches!(
            self.record.entries.last(),
            Some(Entry::Agent { unsaid, .. }) if !unsaid.is_empty()
        );
        let Ok(seat) = self.seat_mut(turn.slot) else {
            return;
        };
        let received = turn.received();
        let refused = matches!(result, Ok(Stop::Refusal));
        let mut sent = seat.standing.seen.clone();
        sent.spoke(index);
        let before = turn.stood.unsure(&sent, turn.changed);
        if failed || refused {
            // ⚠ Whatever is sent again: its session may have all of this, for as
            // long as there is one.
            seat.standing.may.add(&sent);
        }
        if turn.caught_up && failed && !received {
            // It took nothing in: all of it goes again, shown first again.
            seat.standing = before.clone();
        } else {
            if turn.caught_up && refused && !seat.protocol.keeps_refused() {
                // ⚠ The protocol keeps nothing of a prompt that was refused:
                // what went with it goes again, without what was refused.
                seat.standing.seen = before.seen.clone();
                seat.standing.seen.spoke(turn.entry);
                seat.standing.trusted &= !turn.changed;
            }
            if unreported {
                // The reply is its own. Leave the snapshot's other changes
                // pending until the next prompt that carries a hand-over.
                seat.standing.seen.own.push(index);
            } else {
                seat.standing.seen.spoke(index);
            }
        }
        // ⚠ Where nothing says what became of the message, a session opened
        // again is told of it once more: better twice than never.
        let unknown = result.as_ref().is_err_and(|why| why.code.is_none());
        let standing = if unknown {
            before
        } else {
            seat.standing.clone()
        };
        self.keep_session(turn.slot, standing);
    }

    /// Records a turn that ended with `result`, signed by its agent, the
    /// files then as the snapshot `after` has them. Returns what it changed
    /// in them, in a line, when it changed any, and what the chat keeps of
    /// what it said.
    fn ended(
        &mut self,
        turn: &Turn,
        result: &Result<Stop, RpcError>,
        after: Option<&str>,
    ) -> (Option<String>, Found) {
        let Ok(seat) = self.seat(turn.slot) else {
            return (None, Found::default());
        };
        let (id, signed) = (seat.id.clone(), seat.signed());
        // None where its agent did not say.
        let stopped = match result {
            Ok(stop) => stop.name().map(str::to_owned),
            Err(refusal) => Some(format!("error: {}", refusal.message)),
        };
        let said = turn.said.text();
        let calls = turn.calls.iter();
        let edits = calls.map(|call| (call.said.as_slice(), call.about.as_slice()));
        let account = self.files.accounted(edits, after);
        let files = turn.files(account.as_ref(), &self.files.cwd);
        let edited = account.as_ref().map(|account| -> Vec<Value> {
            let edited = account.edited.iter();
            edited.map(|path| saved(path)).collect()
        });
        let renamed = account.as_ref().map(|account| -> Vec<Value> {
            let renamed = account.renamed.iter();
            renamed
                .map(|(was, is)| json!([saved(was), saved(is)]))
                .collect()
        });
        let aliases = account.as_ref().map(|account| {
            files
                .iter()
                .filter_map(|name| account.alias(&self.files.cwd, name))
                .map(|(name, target)| json!([saved(&name), saved(&target)]))
                .collect::<Vec<_>>()
        });
        let mut row = json!({
            "by": id, "signed": signed, "text": said, "files": files, "stopped": stopped,
        });
        if result.is_err()
            && let Some(slot) = self.before
            && let Ok(previous) = self.seat(slot)
            && let Some(fields) = row.as_object_mut()
        {
            fields.insert("working".to_owned(), json!(previous.id));
        }
        let row = with(row, "snapshot", after);
        let row = with(row, "notes", self.files.noted(after));
        let row = with(row, "edited", edited);
        let row = with(row, "renamed", renamed.filter(|all| !all.is_empty()));
        let row = with(row, "aliases", aliases.filter(|all| !all.is_empty()));
        let older = account
            .as_ref()
            .and_then(|account| all_saved(&account.older));
        let row = with(row, "older", older);
        // Keep the actual paths so a later hand-over can check them again. ⚠ None
        // of a review: nothing says they are of its agent's turn.
        let review = self.files.begun.as_ref().is_some_and(|begun| begun.review);
        let unsaid: Vec<_> = account
            .filter(|_| !review)
            .into_iter()
            .flat_map(|account| account.others)
            .map(|change| (change.how(), change.path))
            .collect();
        let others = (!unsaid.is_empty()).then(|| {
            unsaid
                .iter()
                .map(|(how, path)| json!({"how":how,"path":saved(path)}))
                .collect::<Vec<_>>()
        });
        let row = with(row, "unsaid", others);
        let entry = Entry::Agent {
            by: signed,
            text: told(&said, stopped.as_deref()),
            silent: said.trim().is_empty(),
            files,
            unsaid,
        };
        // A repeated completion has to refer to the same targets as before.
        let changed = self.files.heed(&row);
        let (row, kept) = self.with_kept(row, &said, &entry);
        self.record.push(entry, row);
        (changed.then(|| self.last_changed()).flatten(), kept)
    }

    /// The line saying the chat went back to the agent before, when the turn
    /// that ended was a newly joined agent's first and failed.
    fn back_after(&mut self, result: &Result<Stop, RpcError>) -> Option<String> {
        let before = self.before.take()?;
        if result.is_ok() {
            return None;
        }
        let failed = self.seat(self.current).ok()?.title.clone();
        self.seat(before).ok()?;
        self.current = before;
        self.strays(failed.clone(), false);
        Some(format!(
            "(back to {}: {failed}'s turn failed)",
            self.working()
        ))
    }
}
