//! The session each agent has in the chat and how much of the chat that
//! knows, kept in the record after each turn: it is opened again as the chat
//! is, or as its agent is started again. One that cannot be is followed by a
//! new one, which is sent what it needs.

use std::collections::{BTreeSet, HashMap};

use anyhow::Result;
use serde_json::{Value, json};

use super::record::Record;
use super::seats::{Gone, Seat, Seen, Standing, Unheard, new_session};
use super::{Chat, Event, UPDATE};
use crate::acp::{Incoming, Initialized, Process, Reopens, refused, text};
use crate::text::printable;

/// What an agent that loads a session says before its answer that is of how
/// the session is now: all else there was said in it before.
const NOW: [&str; 5] = [
    "available_commands_update",
    "config_option_update",
    "current_mode_update",
    "session_info_update",
    "usage_update",
];

/// How an agent came to the session it is in.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Began {
    /// It is its first one here, or it can open none again.
    New,
    /// It is the one it had.
    Again,
    /// It is a new one: why the one it had could not be opened.
    Instead(String),
    /// It is a new one: the one it had has what is kept from its agent.
    Without,
}

/// What an agent answered as it opened the session it had, how that stands to
/// the chat, and what fills it.
pub(super) type Reopened = (Value, Standing, Filled);

/// The tokens in a session's context and how many that can hold, each where its
/// agent says.
pub(super) type Filled = (Option<u64>, Option<u64>);

/// An agent's session as the chat last left it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Kept {
    session: String,
    pub(super) standing: Standing,
    /// What its agent last said of its context.
    pub(super) context: Filled,
}

/// What a session knows, as `row` has it: its messages are numbered from one
/// there, as everywhere they are named.
fn seen(row: &Value) -> Option<Seen> {
    let number = |value: &Value| usize::try_from(value.as_u64()?).ok();
    let places = |key: &str| -> Vec<usize> {
        let all = row.get(key).and_then(Value::as_array);
        let all = all.into_iter().flatten().filter_map(number);
        all.filter_map(|number| number.checked_sub(1)).collect()
    };
    Some(Seen {
        through: number(row.get("through")?)?,
        own: places("own"),
        without: places("without"),
    })
}

/// What `row` has of a session's context.
fn filled(row: &Value) -> Filled {
    let count = |key: &str| row.get("context")?.get(key)?.as_u64();
    (count("used"), count("size"))
}

/// Writes `seen` into `row`.
fn write_seen(row: &mut Value, seen: &Seen) {
    row["through"] = json!(seen.through);
    for (key, places) in [("own", &seen.own), ("without", &seen.without)] {
        if !places.is_empty() {
            row[key] = places.iter().map(|at| at + 1).collect();
        }
    }
}

impl Record {
    /// The session that the agent `id` had here, where it may be opened again. ⚠
    /// With it all that is in it would come back: one that has what is kept from
    /// its agent by now is not.
    pub(super) fn to_open(&self, id: &str) -> Option<&Kept> {
        let kept = self.sessions.of(id)?;
        let hidden = |at: usize| kept.standing.has(at) && self.hides(at + 1, id);
        (!(0..self.entries.len()).any(hidden)).then_some(kept)
    }
}

impl Kept {
    /// The one that `row`, of a record, holds: none where it only says that
    /// the last one is not to be opened again.
    fn read(row: &Value) -> Option<Self> {
        Some(Self {
            session: text(row, "session")?.to_owned(),
            standing: Standing {
                seen: seen(row)?,
                may: row.get("may").and_then(seen).unwrap_or_default(),
                trusted: row.get("passed") == Some(&Value::Bool(true)),
            },
            context: filled(row),
        })
    }

    /// The row for it, of the agent `id`.
    fn row(&self, id: &str) -> Value {
        let mut row = json!({
            "knows": id, "session": self.session, "passed": self.standing.trusted,
        });
        write_seen(&mut row, &self.standing.seen);
        if self.standing.may != Seen::default() {
            write_seen(&mut row["may"], &self.standing.may);
        }
        if self.context != (None, None) {
            row["context"] = json!({ "used": self.context.0, "size": self.context.1 });
        }
        row
    }
}

/// The sessions there are to open again, each by its agent's id.
#[derive(Default)]
pub(super) struct Sessions(HashMap<String, Kept>);

impl Sessions {
    pub(super) fn of(&self, id: &str) -> Option<&Kept> {
        self.0.get(id)
    }

    /// A late reply belongs to the same session, even in records where the
    /// last explicit account of what it knows was written at the turn's end.
    pub(super) fn spoke_late(&mut self, id: &str, index: usize) {
        if let Some(kept) = self.0.get_mut(id) {
            kept.standing.seen.spoke(index);
        }
    }

    /// The agents that have a session here, by their ids, in order.
    pub(super) fn agents(&self) -> BTreeSet<String> {
        self.0.keys().cloned().collect()
    }

    /// The agents whose sessions know one of the messages `numbers`, by their
    /// ids, in order.
    pub(super) fn knowing(&self, numbers: &BTreeSet<usize>) -> Vec<String> {
        let mut knowing: Vec<String> = Vec::new();
        for (id, kept) in &self.0 {
            let mut places = numbers.iter().filter_map(|number| number.checked_sub(1));
            if places.any(|at| kept.standing.has(at)) {
                knowing.push(id.clone());
            }
        }
        knowing.sort();
        knowing
    }

    /// Takes in a line of the chat's record, as it is written or read again.
    pub(super) fn heed(&mut self, row: &Value) {
        // ⚠ A message whose line is lost leaves the numbers of those behind it
        // to others: how much a session knows is counted by them.
        if row.get("damaged").is_some() {
            self.0.clear();
        }
        if let Some(id) = text(row, "knows") {
            match Kept::read(row) {
                Some(kept) => self.0.insert(id.to_owned(), kept),
                None => self.0.remove(id),
            };
        }
        if let Some(kept) = text(row, "fills").and_then(|id| self.0.get_mut(id)) {
            kept.context = filled(row);
        }
        // ⚠ An agent that joins in another session has nothing of the last.
        if let (Some(id), Some(session)) = (text(row, "agent"), text(row, "session"))
            && self.of(id).is_some_and(|kept| kept.session != session)
        {
            self.0.remove(id);
        }
    }

    /// Lets go of each that knows more than the `count` messages there are:
    /// by what it was told, the record is not as it was.
    pub(super) fn within(&mut self, count: usize) {
        self.0.retain(|_, kept| {
            let seen = &kept.standing.seen;
            seen.through <= count && seen.own.iter().all(|&at| at < count)
        });
    }
}

impl Chat<'_> {
    /// Keeps that the session of the agent in `slot` stands to the chat as
    /// `standing`, where the agent could open it again.
    pub(super) fn keep_session(&mut self, slot: usize, standing: Standing) {
        let Ok(seat) = self.seat(slot) else {
            return;
        };
        if seat.reopens.is_none() || seat.lost {
            return;
        }
        let kept = Kept {
            session: seat.session.id().to_string(),
            standing,
            context: self.context_of(&seat.id),
        };
        let row = kept.row(&seat.id);
        self.record.keep(&row);
    }

    /// Keeps what the agent `id` said of its context outside its turns: what it
    /// says in one is kept with the end of that.
    pub(super) fn keep_context(&mut self, id: &str) {
        let now = self.context_of(id);
        if self
            .record
            .sessions
            .of(id)
            .is_some_and(|kept| kept.context != now)
        {
            let context = json!({ "used": now.0, "size": now.1 });
            self.record
                .keep(&json!({ "fills": id, "context": context }));
        }
    }

    /// Has the agent `id` open no session again that it had here: the next one
    /// it is started for is new. What it told of its context was of that one.
    pub(super) fn let_go(&mut self, id: &str) {
        self.begins_anew(id);
        if self.record.sessions.of(id).is_some() {
            self.record.keep(&json!({ "knows": id }));
        }
    }

    /// Starts the agent `id` in `slot`, or takes its process where it is
    /// `started`, and opens its session. ⚠ One that stops over the session it
    /// had here is started once more, for a new one: else it would again each
    /// time, and the chat could not be reopened with it.
    pub(super) fn seated(
        &mut self,
        started: Option<Process>,
        slot: usize,
        id: &str,
    ) -> Result<(Seat, Began)> {
        let agent = match started {
            Some(agent) => agent,
            None => {
                self.shared_first(id)?;
                (self.place.start)(id, slot)?
            }
        };
        let had = self.record.sessions.of(id).is_some();
        match self.open(agent, slot, id.to_owned()) {
            Err(why) if why.is::<Gone>() && had && self.record.sessions.of(id).is_none() => {
                let slot = self.next_slot;
                self.next_slot += 1;
                let agent = (self.place.start)(id, slot)?;
                let (seat, _) = self.open(agent, slot, id.to_owned())?;
                Ok((seat, Began::Instead("the agent stopped".to_owned())))
            }
            opened => opened,
        }
    }

    /// Has `agent`, the one called `id`, open the session it had here, where
    /// there is one and, by what it said as it `started`, it can. What it
    /// answered then, and how that session stands to the chat.
    pub(super) fn again(
        &mut self,
        agent: &mut Process,
        slot: usize,
        id: &str,
        started: &Initialized,
    ) -> Result<(Began, Option<Reopened>)> {
        let had = self.record.sessions.of(id).is_some();
        let Some(how) = started.capabilities.reopens().filter(|_| had) else {
            return Ok((Began::New, None));
        };
        let Some(kept) = self.record.to_open(id).cloned() else {
            self.let_go(id);
            return Ok((Began::Without, None));
        };
        let mut params = new_session(self.place.cwd);
        params["sessionId"] = json!(kept.session);
        let answer = self.answer(agent, slot, how.method(), params);
        // ⚠ What it told of one it then did not open is of no session here, and
        // the next can have the same name.
        match &answer {
            Ok(Ok(_)) if how != Reopens::Loads => {}
            Ok(Ok(_)) => self.drops(slot, &kept.session, &NOW),
            _ => self.drops(slot, &kept.session, &[]),
        }
        let why = match answer {
            Ok(Ok(said)) => {
                let mut opened = if said.is_object() { said } else { json!({}) };
                opened["sessionId"] = json!(kept.session);
                self.replaced(slot, started.protocol, &opened);
                return Ok((Began::Again, Some((opened, kept.standing, kept.context))));
            }
            Ok(Err(refusal)) => refused(how.method(), &refusal),
            Err(why) => match why.downcast_ref::<Unheard>() {
                Some(unheard) if unheard.late => why,
                // The person does not want to wait: the session is as it was.
                Some(_) => return Err(why),
                None => {
                    self.let_go(id);
                    return Err(why);
                }
            },
        };
        self.let_go(id);
        Ok((Began::Instead(printable(&format!("{why:#}"))), None))
    }

    /// Drops what the agent in `slot` told of `session` as it was to open that,
    /// but for the kinds `keeps`: as it loads one it tells again of what was said
    /// there before, which the chat has.
    fn drops(&mut self, slot: usize, session: &str, keeps: &[&str]) {
        self.deferred.retain(|event| {
            let Event::Agent(from, Incoming::Notification { method, params }) = event else {
                return true;
            };
            let named = text(params, "sessionId");
            let its = *from == slot && method == UPDATE && named.is_none_or(|of| of == session);
            let kind = text(&params["update"], "sessionUpdate").unwrap_or_default();
            !its || keeps.contains(&kind)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standing(through: usize, own: &[usize], without: &[usize]) -> Standing {
        Standing {
            seen: Seen {
                through,
                own: own.to_vec(),
                without: without.to_vec(),
            },
            may: Seen::default(),
            trusted: true,
        }
    }

    /// What a session knows is read back as it was kept, its messages by the
    /// numbers they have everywhere; a row that holds none lets go of it.
    #[test]
    fn a_session_is_read_back_as_it_was_kept() {
        let kept = Kept {
            session: "s1".to_owned(),
            standing: Standing {
                may: standing(6, &[], &[1]).seen,
                ..standing(4, &[5], &[1])
            },
            context: (Some(45), Some(100)),
        };
        let row = kept.row("fake");
        assert_eq!(
            row,
            json!({ "knows": "fake", "session": "s1", "through": 4, "passed": true,
                "own": [6], "without": [2], "may": { "through": 6, "without": [2] },
                "context": { "used": 45, "size": 100 } })
        );
        let mut all = Sessions::default();
        all.heed(&row);
        assert_eq!(all.of("fake"), Some(&kept));
        assert_eq!(all.of("other"), None);
        // What it was sent last it may have.
        assert_eq!(all.knowing(&[2, 7].into()), Vec::<String>::new());
        assert_eq!(all.knowing(&[2, 5].into()), ["fake"]);
        assert_eq!(all.knowing(&[2, 6].into()), ["fake"]);
        all.heed(&json!({ "knows": "fake" }));
        assert_eq!(all.of("fake"), None);
    }

    /// What two of its states know together is what either does, of all there
    /// can be of so few messages.
    #[test]
    fn what_a_session_may_have_is_added_and_never_lost() {
        let of = |bits: usize, from: usize, to: usize| -> Vec<usize> {
            (from..to).filter(|at| bits & (1 << at) != 0).collect()
        };
        let mut all = Vec::new();
        for through in 0..=3 {
            for bits in 0..(1 << 5) {
                all.push(Seen {
                    through,
                    own: of(bits, through, 5),
                    without: of(bits, 0, through),
                });
            }
        }
        for one in &all {
            for other in &all {
                let mut both = one.clone();
                both.add(other);
                for at in 0..6 {
                    assert_eq!(
                        both.knows(at),
                        one.knows(at) || other.knows(at),
                        "{at} of {one:?} and {other:?}: {both:?}"
                    );
                }
            }
        }
    }

    /// A session is not opened again once its agent has joined in another, nor
    /// where it knows of more than the record has.
    #[test]
    fn a_session_is_kept_while_it_is_the_last_and_the_record_is_as_it_was() {
        let joins = |session: &str| json!({ "agent": "fake", "name": "Fake", "session": session });
        let row = Kept {
            session: "s1".to_owned(),
            standing: standing(4, &[5], &[]),
            context: (None, None),
        }
        .row("fake");
        let mut all = Sessions::default();
        all.heed(&row);
        all.heed(&joins("s1"));
        assert!(all.of("fake").is_some());
        all.within(6);
        assert!(all.of("fake").is_some());
        all.within(5);
        assert!(all.of("fake").is_none());
        all.heed(&row);
        all.heed(&joins("s2"));
        assert!(all.of("fake").is_none());
    }
}
