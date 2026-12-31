//! An agent at the limit of its plan: which other one goes on with the message
//! that it could not answer is asked, and never chosen for the person.

use anyhow::Result;

use super::Chat;
use super::handoff::NOT_SENT;
use super::names::Target;
use super::questions::{Asked, Line, Pending, yes_or_no};
use super::record::{Entry, now};
use super::screen::Screen;
use super::turn::Turn;
use crate::acp::RpcError;
use crate::acp::event::Stop;
use crate::text::printable;

/// What agents say as they fail for that, in small letters: the protocol has
/// no word for it.
const SAYS: &[&str] = &[
    "usage limit",
    "usage_limit",
    "rate limit",
    "rate_limit",
    "quota",
    "resource_exhausted",
    "exhausted your",
    "out of credits",
    "out of extra usage",
    "credit balance",
];

/// How they say that one of its limits has come, whatever that is called: a
/// plan can have one for a week, or for a model.
const COMES: &[&str] = &["hit your", "reached your", "limit reached"];

/// What has a limit that is none of a plan's, by the word before `limit`: how
/// much a model takes in or gives at once, and what an agent allows itself.
const OTHERS: &[&str] = &[
    "context",
    "window",
    "token",
    "tokens",
    "output",
    "length",
    "size",
    "turn",
    "turns",
    "call",
    "calls",
    "step",
    "steps",
    "iteration",
    "iterations",
    "recursion",
    "time",
];

/// Whether an agent that failed for `why` says that its plan allows no more.
fn is_of_plan(why: &str) -> bool {
    let why = why.to_lowercase();
    let says = |all: &[&str]| all.iter().any(|one| why.contains(one));
    let words = why.split(|c: char| !c.is_alphanumeric());
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
    let limits = (0..words.len()).filter(|&at| words[at] == "limit");
    let mut called = limits.map(|at| at.checked_sub(1).map(|at| words[at]));
    let of_plan = |name: Option<&str>| name.is_none_or(|name| !OTHERS.contains(&name));
    says(SAYS) || says(COMES) && called.any(of_plan)
}

/// What `line` answers to a choice between `many`: one of them, or none; not
/// there where it answers nothing.
fn picked(line: &str, many: usize) -> Option<Option<usize>> {
    match yes_or_no(line) {
        Some(false) => Some(None),
        Some(true) => (many == 1).then_some(Some(0)),
        None => {
            let number = line.trim().parse::<usize>().ok()?;
            let at = number.checked_sub(1).filter(|at| *at < many)?;
            Some(Some(at))
        }
    }
}

impl Chat<'_> {
    /// What there is to do about a plan's limit as the turn of the agent in
    /// `slot` ended with `result`, the message being the `entry` of the record.
    /// Where it failed for that, a person at a terminal is asked who goes on
    /// with the message; else it is said, once, who could. ⚠ One to an agent
    /// that reviews is for a review, whoever goes on with it.
    pub(super) fn at_limit(
        &mut self,
        screen: &mut Screen<'_, '_>,
        slot: usize,
        result: &Result<Stop, RpcError>,
        entry: usize,
    ) -> Result<()> {
        let Ok(seat) = self.seat(slot) else {
            return Ok(());
        };
        let (id, title) = (seat.id.clone(), seat.title.clone());
        let now = now();
        let Some(used) = self.used_by(slot) else {
            return Ok(());
        };
        // ⚠ Taken whatever ended the turn: what is left would be the next one's.
        let refused = used.refused();
        let failed = match result {
            Ok(Stop::Cancelled) => return Ok(()),
            Ok(_) => refused,
            Err(why) => refused || why.code.is_some() && is_of_plan(&why.message),
        };
        let reached = used.reached(now, failed);
        if !failed && reached.is_none() {
            return Ok(());
        }
        let others = self.others_than(&id);
        if others.is_empty() {
            return Ok(());
        }
        let limit = reached.map(|line| format!(" ({line})")).unwrap_or_default();
        let review = self.reviews(&id);
        let message = match self.record.entries.get(entry) {
            // ⚠ A command of its own means nothing to another.
            Some(Entry::Developer { text, .. }) if !text.trim_start().starts_with('/') => {
                Some(text.clone())
            }
            _ => None,
        };
        if let Some(message) = message.filter(|_| failed && screen.has_person())
            && !self.input_closed
        {
            let what = match review {
                true => "review, in its own review mode",
                false => "message",
            };
            let mut question = format!(
                "? {title} is at the limit of its plan{limit}: which other agent goes on with \
                 your {what}?"
            );
            for (index, other) in others.iter().enumerate() {
                let but = if review && self.review_mode(&other.id).is_none() {
                    " (no provider review mode configured)"
                } else if self.is_at_limit(&other.id, now) {
                    " (at the limit of its plan too, as it last said)"
                } else {
                    ""
                };
                question.push_str(&format!("\n  {}) {}{but}", index + 1, other.name));
            }
            question.push_str("\n  (what else it would be sent is shown first; no sends nothing)");
            let asked = Asked::Instead(message, entry, others, review);
            return self.ask(screen, &question, asked);
        }
        let to = if review { "/reviewer @" } else { "@" };
        let names: Vec<String> = others
            .iter()
            .map(|other| format!("{to}{}", printable(&other.id)))
            .collect();
        screen.note(&format!(
            "({title} is at the limit of its plan{limit}: {} before a message sends it to another \
             agent)",
            names.join(" or ")
        ))
    }

    /// The person's agents but for `id`, as a line that names one would.
    fn others_than(&self, id: &str) -> Vec<Target> {
        let added = self.place.agents.iter().map(|(id, _)| id.as_str());
        let seated = self.seats.iter().map(|seat| seat.id.as_str());
        let mut others: Vec<Target> = Vec::new();
        for other in added.chain(seated) {
            if other != id && others.iter().all(|had| had.id != other) {
                others.push(Target {
                    id: other.to_owned(),
                    name: self.title_of(other),
                    model: None,
                });
            }
        }
        others
    }

    /// Takes `line` as the answer to which agent goes on with a message.
    pub(super) fn goes_on_with(
        &mut self,
        screen: &mut Screen<'_, '_>,
        pending: Pending,
        line: &Line,
    ) -> Result<Option<Turn>> {
        let Asked::Instead(message, entry, others, review) = &pending.asked else {
            return Ok(None);
        };
        let (entry, review) = (*entry, *review);
        let Some(pick) = picked(&line.text, others.len()) else {
            screen.aside("(answer with one of the numbers, or no)")?;
            self.pending = Some(pending);
            return Ok(None);
        };
        let (target, message) = (pick.map(|at| others[at].clone()), message.clone());
        screen.settle()?;
        let Some(target) = target else {
            let working = self.working();
            screen.note(&format!("({NOT_SENT}still {working})"))?;
            return Ok(None);
        };
        if review && self.review_mode(&target.id).is_none() {
            self.unavailable(screen, &target.id, &target.name)?;
            self.pending = Some(pending);
            return Ok(None);
        }
        let turn = if review {
            self.go_review(screen, &target, (&message, Some(entry)), true)?
        } else {
            self.go_to(screen, target, &message, line.at.is_some(), Some(entry))?
        };
        if turn.is_some() {
            self.may_have_asked();
        }
        Ok(turn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plans_limit_is_told_from_any_other_failure() {
        for says in [
            "Internal error: You've hit your usage limit. Try again at 3pm.",
            "Claude AI usage limit reached|1766000000",
            "You've hit your limit · resets 3pm (America/Chicago)",
            "You've hit your session limit · resets 1:50am (Asia/Tokyo)",
            "You've hit your weekly limit · resets Jan 4 at 10am. This turn was not finished.",
            "You've hit your Opus limit · resets Jan 4",
            "5-hour limit reached ∙ resets 3pm",
            "Limit reached: try again at 3pm",
            "You're out of extra usage · resets 3pm",
            "Your workspace is out of credits. Ask your workspace owner to refill",
            "Usage limit reached for gemini-3-pro",
            "You have exhausted your daily quota on this model.",
            "Quota exceeded for quota metric 'Requests'",
            "RESOURCE_EXHAUSTED",
            "Rate limit reached for gpt-6 on tokens per min (TPM): Limit 30000, Used 30000",
            "Usage limit reached for the 1M context window",
            "Your credit balance is too low",
        ] {
            assert!(is_of_plan(says), "{says}");
        }
        for says in [
            "Internal error",
            "Authentication required",
            "the context limit was reached",
            "Context window limit reached: compact and try again",
            "Output token limit reached for this response",
            "You've reached your maximum output tokens for this response",
            "API Error: Claude's response exceeded the 32000 output token maximum",
            "Maximum number of turns reached: you have reached your turn limit of 25",
            "Tool call limit reached (100)",
            "Recursion limit reached",
            "",
        ] {
            assert!(!is_of_plan(says), "{says}");
        }
    }

    #[test]
    fn one_of_several_is_picked_by_its_number_alone() {
        assert_eq!(picked(" 2 ", 2), Some(Some(1)));
        assert_eq!(picked("no", 2), Some(None));
        assert_eq!(picked("yes", 1), Some(Some(0)));
        for (line, many) in [("yes", 2), ("0", 2), ("3", 2), ("go on", 1), ("", 1)] {
            assert_eq!(picked(line, many), None, "{line}");
        }
    }
}
