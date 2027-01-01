//! An agent that one of the chat's has started, which has a session of its own.

use std::sync::Arc;

use serde_json::Value;

use super::calls::Calls;
use crate::acp::shared::event::{self, AgentEvent, Status};
use crate::acp::shared::updates::Happened;
use crate::acp::text;

pub(super) struct Started {
    /// The session of the agent that started it.
    by: Arc<str>,
    /// The name it was given, or nothing.
    pub(super) title: String,
    status: Status,
    /// Whether it has been told of.
    known: bool,
    /// Whether a list of what goes on has named it since it came to rest. ⚠
    /// One that named it before may be older than the word that it rests.
    named_at_rest: bool,
    /// What it has told of. ⚠ What it does is part of the turn it went to work
    /// in, also where that is over by now.
    pub(super) calls: Calls,
}

impl Started {
    /// The one in `session`, first told of in `turn` by the agent of `by`.
    pub(super) fn new(by: &Arc<str>, session: &str, turn: Option<usize>) -> Self {
        let mut calls = Calls::new(session);
        calls.told.turn = turn;
        Self {
            by: Arc::clone(by),
            title: String::new(),
            status: Status::default(),
            known: false,
            named_at_rest: false,
            calls,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.status == Status::InProgress
    }

    /// Takes `named`, the name it is given, and `state`, how it is said to be
    /// by now, while the agent that started it is in `turn`: how it stands,
    /// where that is news.
    pub(super) fn hear(
        &mut self,
        named: Option<&Value>,
        state: &Value,
        turn: Option<usize>,
    ) -> Option<Happened> {
        let mut news = !std::mem::replace(&mut self.known, true);
        let named = named.filter(|named| named.is_null() || named.is_string());
        if let Some(named) = named {
            let title = named.as_str().unwrap_or_default().trim();
            news |= self.title != title;
            title.clone_into(&mut self.title);
        }
        let status = match text(state, "state") {
            Some("idle") => match text(state, "stopReason") {
                Some("error") => Some(Status::Failed),
                Some("cancelled") => Some(Status::Cancelled),
                _ => Some(Status::Completed),
            },
            // Its agent no longer knows: nothing has begun or ended by that.
            None | Some("unknown") => None,
            Some(_) => Some(Status::InProgress),
        };
        // That it rests is told by both sessions: the first says how it ended.
        let another = |now: &Status| *now != self.status && !(now.is_over() && self.is_over());
        if let Some(status) = status.filter(another) {
            if status == Status::InProgress {
                self.calls.told.turn = turn;
            }
            self.status = status;
            self.named_at_rest = false;
            news = true;
        }
        news.then(|| self.told())
    }

    /// Takes a list of what goes on in the session `of`, which has `named`
    /// it or not: only the agent that started it says so by leaving it out.
    pub(super) fn listed(&mut self, of: &str, named: bool) {
        if named {
            self.named_at_rest = self.is_over();
        } else if *self.by == *of {
            self.named_at_rest = false;
        }
    }

    /// Whether it rests, and was said to have something going since.
    pub(super) fn named_at_rest(&self) -> bool {
        self.named_at_rest
    }

    pub(super) fn is_over(&self) -> bool {
        self.status.is_over()
    }

    /// Gives it up, the agent that started it being gone: how it stands,
    /// where it was not over.
    pub(super) fn ends(&mut self) -> Vec<Happened> {
        let mut happened = self.calls.ends();
        if !self.is_over() {
            self.status = Status::Cancelled;
            happened.push(self.told());
        }
        happened
    }

    /// The session of the agent that started it.
    pub(super) fn by(&self) -> &str {
        &self.by
    }

    fn told(&self) -> Happened {
        Happened {
            session: Arc::clone(&self.by),
            turn: self.calls.told.turn,
            event: AgentEvent::Agent(event::Started {
                session: Arc::clone(self.calls.told.session()),
                title: self.title.clone(),
                status: self.status,
            }),
        }
    }
}
