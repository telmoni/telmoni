//! One message and what its agent does with it, from its sending to what is
//! kept of it.

use std::collections::VecDeque;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::{Value, json};

use super::files::{Edit, all_saved, saved};
use super::handoff::{Delivery, Stage};
use super::message::Message;
use super::permission::{Ask, CANCELLED};
use super::record::{Entry, millis, now, told, with};
use super::screen::Screen;
use super::seats::{Parts, Standing};
use super::usage::count;
use super::{Chat, ENDED, Event, UPDATE};
use crate::acp::event::{Tokens, ToolCall, Usage};
use crate::acp::{AgentEvent, Incoming, Process, RpcError, Work, text, went_to_work};

/// How long an agent is listened to after the answer that ends its turn, for
/// an update sent just behind it, and how long at most.
const QUIET: Duration = Duration::from_millis(50);
const LINGER: Duration = Duration::from_secs(1);

/// How long an agent has to begin on a message it has taken, where the work it
/// has just ended may have been on something else, or was never begun.
const BEGINS: Duration = Duration::from_secs(1);

/// The most times a tool call's changes are kept as it said them.
const TIMES: usize = 4;

/// One prompt and what the agent does with it.
pub(super) struct Turn {
    /// The slot of the agent it is with.
    pub(super) slot: usize,
    /// The request its message was sent under.
    request: u64,
    /// Its agent's work, where the answer to the message does not end the
    /// turn: that and the end of the work on it then come each by itself, in
    /// either order.
    work: Option<Work>,
    /// Which entry of the record its message is.
    entry: usize,
    /// How the agent stood before it was caught up, where it was.
    stood: Option<Standing>,
    pending_handoff: bool,
    /// Whether the agent has begun on it: it then has what it was sent.
    pub(super) begun: bool,
    pub(super) cancelling: bool,
    /// Whether what its agent has yet to say is only kept.
    pub(super) undrawn: bool,
    /// Permission requests waiting for the person: the first is the one
    /// shown, when one of this turn's is.
    pub(super) asks: VecDeque<Ask>,
    /// What the agent has said in it, and the message it is in.
    said: String,
    message: Message,
    /// Its tool calls that said they change files, in the order they began.
    calls: Vec<Reported>,
    parts: Parts,
    /// What its agent has said its model calls used, added up.
    used: Option<Tokens>,
}

/// The changes to files a tool call has said it makes.
struct Reported {
    /// The call's id.
    call: String,
    /// What they are, each time it said so: the last is what it says now.
    said: Vec<Vec<Edit>>,
    /// The files it says it is about, one it renames by both names.
    about: Vec<String>,
    /// Whether it said that it is done.
    done: bool,
    /// What it holds as a permission request said, until a report of its
    /// own says what it holds.
    proposed: Option<Value>,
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

    /// Adds one model call to the turn's count.
    pub(super) fn used(&mut self, tokens: Tokens) {
        self.used.get_or_insert_default().add(tokens);
    }

    /// The files its agent said it changed, but for those of which `made`,
    /// told whether the call that said so is done, says that it did not; and
    /// those it was about that were `renamed`.
    fn files(
        &self,
        made: impl Fn(&str, bool) -> bool,
        renamed: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let mut files: Vec<String> = Vec::new();
        for call in &self.calls {
            let edited = call.said.last().into_iter().flatten();
            let edited = edited.map(|edit| &edit.path);
            let edited = edited.filter(|name| made(name, call.done));
            let from = call.about.iter().filter(|name| renamed(name));
            for name in edited.chain(from) {
                if !files.contains(name) {
                    files.push(name.clone());
                }
            }
        }
        files
    }

    /// Keeps a tool call's report. Returns the call as a permission request
    /// proposed it, where the report says only that it is done: what was
    /// proposed is then what it changed.
    pub(super) fn called(&mut self, call: ToolCall<'_>) -> Option<Value> {
        self.told(call, false)
    }

    /// Keeps the proposal in a permission request.
    pub(super) fn proposed(&mut self, call: ToolCall<'_>) {
        self.told(call, true);
    }

    /// Keeps `call` as its agent tells of it: a report, or a `proposal`.
    fn told(&mut self, call: ToolCall<'_>, proposal: bool) -> Option<Value> {
        // Text either side of a tool is two things said.
        if !self.said.is_empty() && !self.said.ends_with('\n') {
            self.said.push('\n');
        }
        self.parts.keep(call.fields);
        self.reported(call, proposal)
    }

    /// The call `id` is not to be made, or was not: what it said it changes
    /// is no change, and what was proposed for it is not what it does.
    pub(super) fn unmade(&mut self, id: &str) {
        self.calls.retain_mut(|call| {
            if call.call == id {
                call.proposed = None;
            }
            call.done || call.call != id
        });
    }

    /// Keeps the changes to files a tool call reports, or a permission
    /// request proposes for it. Returns the proposal that a report confirms
    /// by saying only that the call is done.
    fn reported(&mut self, call: ToolCall<'_>, proposal: bool) -> Option<Value> {
        let update = call.fields;
        let id = call.id().unwrap_or_default();
        if call.failed() {
            self.unmade(id);
            return None;
        }
        let edits: Vec<Edit> = call
            .changes()
            .map(|change| Edit {
                path: change.path.to_owned(),
                old: change.old_text.map(str::to_owned),
                new: change.new_text.unwrap_or_default().to_owned(),
            })
            .collect();
        let about = update.get("locations").and_then(Value::as_array);
        let about = about.map(|all| all.iter().filter_map(|at| text(at, "path")));
        let about: Option<Vec<String>> = about.map(|all| all.map(str::to_owned).collect());
        // The word that a call has begun is of another than one that is done.
        let begins = call.announced;
        let its = |call: &&mut Reported| call.call == id && !(begins && call.done);
        let done = call.status() == Some("completed");
        // What is null was not said.
        let content = update.get("content").filter(|said| !said.is_null());
        // ⚠ Only by its id is a later report known to be of the call proposed.
        let held = content.filter(|_| proposal && call.id().is_some());
        match self.calls.iter_mut().rev().find(its) {
            Some(call) => {
                call.done |= done;
                if proposal {
                    // What a report has said already is not said only here.
                    if !edits.is_empty() && call.said.last() != Some(&edits) {
                        call.proposed = held.cloned();
                    }
                } else if content.is_some() {
                    call.proposed = None;
                }
                if !edits.is_empty() {
                    call.say(edits, call.done);
                }
                call.about = about.unwrap_or_else(|| std::mem::take(&mut call.about));
                if done && !proposal {
                    let content = call.proposed.take()?;
                    return Some(json!({ "toolCallId": id, "content": content }));
                }
            }
            None if edits.is_empty() => {}
            None => self.calls.push(Reported {
                call: id.to_owned(),
                said: vec![edits],
                about: about.unwrap_or_default(),
                done,
                proposed: held.cloned(),
            }),
        }
        None
    }

    /// Keeps what `update` adds to the turn's record: its text, and the
    /// files a change names. Returns what [`Turn::called`] does, of a call.
    pub(super) fn heard(
        &mut self,
        event: Option<AgentEvent<'_>>,
        update: &Value,
        cwd: &Path,
    ) -> Option<Value> {
        self.begun = true;
        match event {
            Some(AgentEvent::Text(message)) => {
                let open = !self.said.is_empty() && !self.said.ends_with('\n');
                self.parts.keep(update);
                self.said.push_str(&self.message.hear(message, open));
            }
            Some(AgentEvent::ToolCall(call)) => {
                let proposed = self.called(call);
                for ask in &mut self.asks {
                    ask.hear(update, cwd);
                }
                return proposed;
            }
            _ => {
                self.parts.keep(update);
                if let Some(work) = &mut self.work {
                    work.heard(update);
                }
            }
        }
        None
    }

    /// When an answer could first have been typed, even before a change.
    fn first_asked(&self) -> Option<Instant> {
        self.asks.front()?.first_shown()
    }

    /// Takes `line` as the answer to the request shown, or says why it is
    /// none. ⚠ Never to one not yet shown: the chat shows the next that waits.
    pub(super) fn answer(
        &mut self,
        agent: &mut Process,
        screen: &mut Screen<'_, '_>,
        line: &str,
    ) -> Result<()> {
        let Some((option, _, kind)) = self.asks.front().and_then(|ask| ask.chosen(line)) else {
            return screen.aside("(answer with one of the numbers)");
        };
        let outcome = json!({ "outcome": "selected", "optionId": option });
        let refused = kind.starts_with("reject");
        if let Some(ask) = self.asks.pop_front() {
            agent.respond(&ask.id, json!({ "outcome": outcome }));
            if refused {
                self.unmade(ask.call.id());
            }
        }
        screen.settle()
    }

    pub(super) fn refuse_all(
        &mut self,
        agent: &mut Process,
        screen: &mut Screen<'_, '_>,
    ) -> Result<()> {
        for ask in std::mem::take(&mut self.asks) {
            agent.respond(&ask.id, CANCELLED.clone());
            self.unmade(ask.call.id());
        }
        screen.settle()
    }
}

impl Chat<'_> {
    /// Sends `delivery` to the agent in `slot`, and makes it the one working
    /// now.
    pub(super) fn prompt(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        delivery: Delivery,
    ) -> Result<Option<Turn>> {
        let handoff = delivery.journaled;
        let seat = self.seat(slot)?;
        let (id, title, signed, session, stood) = (
            seat.id.clone(),
            seat.title.clone(),
            seat.signed(),
            seat.session.id().to_owned(),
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
        let block = |text: &str| json!({ "type": "text", "text": text });
        let mut prompt: Vec<Value> = hand_over.into_iter().map(block).collect();
        prompt.push(block(&delivery.message));
        if let Some(hand_over) = hand_over {
            self.record
                .write(&json!({ "handOver": id, "text": hand_over }));
        }
        let index = self.record.entries.len();
        // ⚠ Whoever sends has just looked at the files: the turn's changes
        // are counted from that snapshot.
        let seen = self.files.quiet();
        let row = json!({ "by": "developer", "to": id, "text": delivery.message });
        let row = with(row, "snapshot", seen);
        let row = with(row, "notes", self.files.noted(seen));
        let row = with(row, "began", seen.map(|_| millis()));
        let row = with(row, "attempt", self.record.attempt(handoff, index));
        self.files.heed(&row);
        let entry = Entry::Developer {
            to: title,
            text: delivery.message,
        };
        self.record.push(entry, row);
        let seat = self.seat_mut(slot)?;
        let request = seat.agent.request(
            "session/prompt",
            json!({ "sessionId": session, "prompt": prompt }),
        );
        if let Some(through) = delivery.context_through {
            seat.standing.trusted = true;
            seat.standing.seen.caught_up(through);
        }
        seat.standing.seen.spoke(index);
        let work = seat.session.turn();
        let title = seat.title.clone();
        if let Some(line) = notice {
            screen.note(&line)?;
        }
        if delivery.context_through.is_none() {
            screen.note(&format!(
                "(a command of {title}'s own goes alone: what {title} missed goes with your \
                 next message)"
            ))?;
        }
        Ok(Some(Turn {
            slot,
            request,
            work,
            entry: index,
            stood: delivery.hand_over.map(|_| stood),
            pending_handoff: handoff,
            begun: false,
            cancelling: false,
            undrawn: false,
            asks: VecDeque::new(),
            said: String::new(),
            message: Message::default(),
            calls: Vec::new(),
            parts: Parts::default(),
            used: None,
        }))
    }

    /// Tells its agent to stop `turn`, refusing what it has asked: the turn
    /// ends when the agent says it has.
    pub(super) fn cancel(&mut self, screen: &mut Screen<'_, '_>, turn: &mut Turn) -> Result<()> {
        turn.cancelling = true;
        self.gone = turn.first_asked().or(self.gone);
        let session = self.seat(turn.slot)?.session.id().to_owned();
        let agent = self.agent(turn.slot)?;
        agent.notify("session/cancel", json!({ "sessionId": session }));
        turn.refuse_all(agent, screen)
    }

    /// Ends `turn` as the chat ends, for `why`. ⚠ Every agent is stopped
    /// first, so that what is kept of the files is how they were left. What
    /// is still to be drawn is not waited for: there can be much of it.
    pub(super) fn cut(
        &mut self,
        screen: &mut Screen<'_, '_>,
        mut turn: Turn,
        why: &str,
    ) -> Result<()> {
        turn.undrawn = why == ENDED;
        Process::stop_all(self.seats.iter_mut().map(|seat| &mut seat.agent));
        self.over(screen, turn, Err(RpcError::unanswered(why)))
    }

    /// Takes the answer to the message of `turn`, which ends it where its
    /// agent tells of no work apart from that. ⚠ Where one does, whether it has
    /// the message is kept at once: it may stop before it says any more.
    pub(super) fn prompt_answer(
        &mut self,
        screen: &mut Screen<'_, '_>,
        mut turn: Turn,
        result: Result<Value, RpcError>,
    ) -> Result<Option<Turn>> {
        let Some(work) = &mut turn.work else {
            self.over(screen, turn, result)?;
            return Ok(None);
        };
        let received = work.answered(result);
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
        screen: &mut Screen<'_, '_>,
        turn: &mut Option<Turn>,
    ) -> Result<()> {
        let Some(active) = turn.as_mut() else {
            return Ok(());
        };
        let busy = self.seat(active.slot)?.session.busy();
        let work = active.work.as_ref();
        let Some((ended, sure)) = work.and_then(|work| work.over(busy, active.cancelling)) else {
            return Ok(());
        };
        if !sure && self.begins(active) {
            return Ok(());
        }
        match turn.take() {
            Some(over) => self.over(screen, over, ended),
            None => Ok(()),
        }
    }

    /// Whether the agent of `turn` goes to work within a moment. What comes
    /// by then is taken after, in its turn.
    fn begins(&mut self, turn: &mut Turn) -> bool {
        let until = Instant::now() + BEGINS;
        let mut heard = 0;
        loop {
            while let Some(event) = self.deferred.get(heard) {
                match event {
                    Event::Agent(slot, Incoming::Closed) if *slot == turn.slot => return false,
                    Event::Agent(slot, Incoming::Notification { method, params })
                        if *slot == turn.slot
                            && method == UPDATE
                            && self
                                .seat(*slot)
                                .is_ok_and(|seat| seat.session.is_its(params))
                            && went_to_work(&params["update"]) =>
                    {
                        return true;
                    }
                    // It was pressed to stop this turn, which is as good as over.
                    Event::Interrupt if !turn.cancelling => {
                        turn.cancelling = true;
                        self.deferred.remove(heard);
                        return false;
                    }
                    Event::Interrupt => return false,
                    _ => heard += 1,
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(event) => self.deferred.push_back(event),
                Err(_) => return false,
            }
        }
    }

    fn mark_delivery(&mut self, screen: &mut Screen<'_, '_>, stage: Stage) -> Result<()> {
        if self.record.mark(stage).is_err() {
            screen
                .aside("(the agent answered, but its response could not be saved for recovery)")?;
        }
        Ok(())
    }

    /// Ends `turn` with `result`: what its agent answered or said as it came
    /// to rest, or why there is no such word.
    pub(super) fn over(
        &mut self,
        screen: &mut Screen<'_, '_>,
        mut turn: Turn,
        mut result: Result<Value, RpcError>,
    ) -> Result<()> {
        let slot = turn.slot;
        // ⚠ One that has begun found its session.
        if !turn.begun {
            self.heed(slot, &result);
        }
        if let Ok(answer) = &result
            && text(answer, "stopReason").is_none()
        {
            // ⚠ The protocol has an agent say how a turn ended: without that
            // nothing says it took the message.
            result = Err(RpcError::unanswered("the agent did not say how it ended"));
        }
        let failed = result.is_err();
        if turn.cancelling && result.as_ref().is_err_and(|why| why.code.is_some()) {
            // One that fails on being told to stop has stopped.
            result = Ok(json!({ "stopReason": "cancelled" }));
        }
        let unknown = result.as_ref().is_err_and(|why| why.code.is_none());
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
        // ⚠ Kept first, whether all this can be shown or not: the chat may be
        // ending as its terminal has gone.
        let files = after.as_ref().ok().and_then(Option::as_deref);
        let changed = self.ended(&turn, &result, files);
        let used = turn.used;
        self.stood(turn, failed, &result);
        closed.and(after.map(|_| ()))?;
        self.missed(screen)?;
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
        Ok(())
    }

    /// Draws the end of `turn`, `result` being what its agent answered: with
    /// it goes whatever that had asked. All of it is heard, also where it can
    /// no longer be drawn.
    fn close(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: &mut Turn,
        result: &Result<Value, RpcError>,
    ) -> Result<()> {
        let seat = self.seat_mut(turn.slot)?;
        let keeps_refused = seat.protocol.keeps_refused();
        let mut said = Ok(());
        let asked = turn.first_asked();
        if asked.is_some() {
            said = screen.aside(&format!(
                "(the question above is gone: {}'s turn ended before your answer)",
                seat.title
            ));
        }
        let refused = turn.refuse_all(&mut seat.agent, screen);
        // ⚠ Its answer may be on its way: it is no message to any agent.
        self.gone = asked.or(self.gone);
        // What an agent says in its turn comes before the word that it rests.
        let heard = if turn.work.is_none() {
            self.last_words(screen, turn)
        } else {
            Ok(())
        };
        // A late model call still takes precedence over a legacy total.
        if turn.used.is_none()
            && let Ok(answer) = result
            && let Some(tokens) = Tokens::read(&answer["usage"])
        {
            turn.used = Some(tokens);
            (self.report)(turn.slot, AgentEvent::Usage(Usage::Tokens(tokens)));
        }
        let outcome = result
            .as_ref()
            .map(|answer| text(answer, "stopReason").unwrap_or_default());
        (self.report)(turn.slot, AgentEvent::TurnEnded(outcome));
        let ended = screen.end_turn(outcome, keeps_refused);
        said.and(refused).and(heard).and(ended)
    }

    /// Hears what the agent of `turn` says just behind the answer that ended
    /// it, until it is quiet: what others say keeps its turn.
    fn last_words(&mut self, screen: &mut Screen<'_, '_>, turn: &mut Turn) -> Result<()> {
        let until = Instant::now() + LINGER;
        let mut drawn = Ok(());
        let mut later = VecDeque::new();
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let event = match self.deferred.pop_front() {
                Some(event) => event,
                None if left.is_zero() => break,
                None => match self.events.recv_timeout(left.min(QUIET)) {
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
                // It was pressed to stop this turn, which has ended.
                Event::Interrupt if !turn.cancelling => turn.cancelling = true,
                event => later.push_back(event),
            }
        }
        later.append(&mut self.deferred);
        self.deferred = later;
        drawn
    }

    /// Settles what the agent of `turn`, which has ended with `result` and
    /// whose answer is the last entry recorded, now knows of the chat.
    fn stood(&mut self, turn: Turn, failed: bool, result: &Result<Value, RpcError>) {
        let index = self.record.entries.len().saturating_sub(1);
        let Ok(seat) = self.seat_mut(turn.slot) else {
            return;
        };
        seat.over.messages.extend(turn.parts.messages);
        seat.over.calls.extend(turn.parts.calls);
        if let Some(stood) = turn.stood {
            let received = turn.work.as_ref().map_or(turn.begun, Work::received);
            if failed && !received {
                // It took nothing in: all of it goes again, shown first again.
                seat.standing = stood;
                return;
            }
            if !seat.protocol.keeps_refused() && refused_it(result) {
                // ⚠ The protocol keeps nothing of a prompt that was refused:
                // what went with it goes again, without what was refused.
                seat.standing.seen = stood.seen;
                seat.standing.seen.spoke(turn.entry);
            }
        }
        seat.standing.seen.spoke(index);
    }

    /// Records a turn that ended with `result`, signed by its agent, the
    /// files then as the snapshot `after` has them. Returns what it changed
    /// in them, in a line, when it changed any.
    fn ended(
        &mut self,
        turn: &Turn,
        result: &Result<Value, RpcError>,
        after: Option<&str>,
    ) -> Option<String> {
        let Ok(seat) = self.seat(turn.slot) else {
            return None;
        };
        let (id, signed) = (seat.id.clone(), seat.signed());
        let stopped = match result {
            Ok(answer) => text(answer, "stopReason").unwrap_or_default().to_owned(),
            Err(refusal) => format!("error: {}", refusal.message),
        };
        let calls = turn.calls.iter();
        let said = calls.map(|call| (call.said.as_slice(), call.about.as_slice()));
        let account = self.files.accounted(said, after);
        let files = turn.files(
            |name, done| match &account {
                Some(account) => account.made(&self.files.cwd, name, done),
                None => done,
            },
            |name| {
                let account = account.as_ref();
                account.is_some_and(|account| account.renamed_from(&self.files.cwd, name))
            },
        );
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
        let mut row = json!({
            "by": id, "signed": signed, "text": turn.said, "files": files, "stopped": stopped,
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
        let older = account
            .as_ref()
            .and_then(|account| all_saved(&account.older));
        let row = with(row, "older", older);
        // Keep the actual paths so a later hand-over can check them again.
        let unsaid: Vec<_> = account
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
        let changed = self.files.heed(&row);
        self.record.push(
            Entry::Agent {
                by: signed.clone(),
                text: told(&turn.said, &stopped),
                silent: turn.said.trim().is_empty(),
                files,
                unsaid,
            },
            row,
        );
        changed.then(|| self.last_changed()).flatten()
    }

    /// The line saying the chat went back to the agent before, when the turn
    /// that ended was a newly joined agent's first and failed.
    fn back_after(&mut self, result: &Result<Value, RpcError>) -> Option<String> {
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

/// Whether a turn ended with its agent refusing what it was asked.
fn refused_it(result: &Result<Value, RpcError>) -> bool {
    matches!(result, Ok(answer) if text(answer, "stopReason") == Some("refusal"))
}
