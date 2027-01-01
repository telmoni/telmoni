//! What the person is asked on the screen: a permission, or a question of this
//! program's own. ⚠ An answer goes to what was on the screen as it was typed, and
//! to nothing else.

use std::time::{Duration, Instant};

use super::input::Input;
use super::look::{Row, Tone};
use super::transcript::Entry;
use super::{View, own};
use crate::acp::event::{Ending, Permission, PermissionEnded, Source};
use crate::chat::{Event, question, stops};
use crate::text::{folded_safely, on_one_line, untabbed};

pub(super) struct Question {
    pub(super) source: Source,
    pub(super) request: Permission,
    pub(super) body: Vec<(String, Tone)>,
}

impl View {
    fn find(&self, source: &Source, id: &serde_json::Value) -> Option<usize> {
        self.questions
            .iter()
            .position(|q| q.source == *source && q.request.id == *id)
    }

    /// An agent asks for a permission, or asks for it otherwise.
    pub(super) fn asks(&mut self, source: &Source, request: &Permission, by: &str) {
        self.pause_reader();
        let item = Question {
            source: source.clone(),
            request: request.clone(),
            body: question(request, by),
        };
        if let Some(i) = self.find(source, &request.id) {
            self.questions[i] = item;
            if i == self.selected {
                self.focus();
                self.hint = "Question changed. Read it again.".into();
            }
        } else {
            self.questions.push(item);
            if self.questions.len() == 1 {
                self.focus();
            }
        }
    }

    /// A permission that was asked for is no question any more.
    pub(super) fn ended(&mut self, source: &Source, end: &PermissionEnded) {
        let Some(i) = self.find(source, &end.id) else {
            return;
        };
        self.questions.remove(i);
        // ⚠ The answer begun to it is none to the question behind it, which
        // has the keys again.
        if self.questions.is_empty() && self.confirmation.is_some() {
            self.response = Input::default();
            self.answering = None;
        }
        if i == self.selected {
            self.selected = i.min(self.questions.len().saturating_sub(1));
            self.focus();
        } else if i < self.selected {
            self.selected -= 1;
        }
        let how = match &end.how {
            Ending::Answered(option) => format!("answered · {}", on_one_line(&option.name)),
            Ending::Withdrawn => "withdrawn".to_owned(),
            Ending::Cancelled => "cancelled".to_owned(),
        };
        let id = on_one_line(&end.id.to_string());
        self.push(Entry::Own(own(&format!("Permission {id} · {how}"))));
    }

    /// The question is another, or is to be read again.
    pub(super) fn focus(&mut self) {
        self.page = 0;
        self.pages = 1;
        self.painted = None;
        self.shown = None;
        self.above = false;
        self.hint.clear();
        self.dirty = true;
    }

    /// What was typed as an answer, if it is one to the question on the screen.
    pub(super) fn answer(&mut self, at: Instant, settle: Duration) -> Option<Event> {
        let text = self.response.take();
        let revision = self.answering.take();
        if stops(&text) {
            return Some(Event::Interrupt);
        }
        let Some(q) = self.questions.get(self.selected) else {
            self.hint = "Question ended. Answer discarded.".into();
            return None;
        };
        if Some(q.request.revision) != revision
            || self.shown.is_none_or(|since| at < since + settle)
        {
            self.hint = "Read the current question and answer again.".into();
            return None;
        }
        if q.request.chosen(&text).is_none() {
            self.hint = if q.request.danger.is_some() {
                "Type yes in full to allow, or no to refuse."
            } else {
                "Pick one of the numbered choices."
            }
            .into();
            return None;
        }
        Some(q.request.reply(&q.source, text))
    }
}

/// `text` of a question in rows, each tab in it marked: that a blank is one can be all
/// that a change changes.
pub(super) fn asked(text: &[(String, Tone)], width: usize) -> Vec<Row> {
    let rows = text.iter().flat_map(|(line, tone)| {
        let paint = tone.paint(line);
        let rows = line.split('\n');
        let rows = rows.flat_map(|line| folded_safely(&untabbed(line, Some('→')), width));
        rows.map(|row| Row::of(paint, row)).collect::<Vec<_>>()
    });
    rows.collect()
}
