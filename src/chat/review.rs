//! The provider enforces read-only access. ACP names modes, but does not
//! define their permissions. Use only the id chosen for this agent.

use anyhow::Result;
use serde_json::{Value, json};

use super::Chat;
use super::folder::MESSAGE;
use super::handoff::NOT_SENT;
use super::mentions::led;
use super::names::{Target, as_name};
use super::output::Output;
use super::questions::Asked;
use super::seats::Seat;
use super::turn::Turn;
use crate::acp::text;
use crate::text::printable;

/// What a row of the record says of who reviews: an agent's id, and whether it
/// does from there on.
pub(super) fn heeds(row: &Value) -> Option<(&str, bool)> {
    let says = row.get("reviews")?;
    Some((text(says, "agent")?, says.get("on")?.as_bool()?))
}

/// Whether `message` asks for a review, by the word it begins with.
fn asks_for_one(message: &str) -> bool {
    let words = message.split_whitespace().map(|word| {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric());
        word.to_lowercase()
    });
    let mut words = words.skip_while(|word| word == "please");
    words.next().is_some_and(|word| word == "review")
}

impl Chat<'_> {
    /// Whether the agent `id` reviews.
    pub(super) fn reviews(&self, id: &str) -> bool {
        self.record.reviewers.contains(id)
    }

    pub(super) fn review_mode(&self, id: &str) -> Option<&str> {
        self.place
            .reviews?
            .get(id)
            .map(String::as_str)
            .filter(|mode| !mode.trim().is_empty() && printable(mode) == *mode)
    }

    /// A reopened chat remembers the requirement. Only the live session can
    /// tell us whether it is met.
    pub(super) fn review_ready(&self, seat: &Seat) -> bool {
        !self.reviews(&seat.id)
            || self.review_mode(&seat.id).is_some_and(|mode| {
                seat.modes
                    .as_ref()
                    .is_some_and(|modes| modes.confirms(mode))
            })
    }

    pub(super) fn unavailable(
        &self,
        screen: &mut Output<'_, '_>,
        id: &str,
        title: &str,
    ) -> Result<()> {
        let id = printable(id);
        screen.aside(&format!("({NOT_SENT}no provider review mode configured for {title}. If it enforces read-only access, use telmoni agent review-mode {id} <mode-id> before opening the chat.)"))
    }

    /// Ask only for the exact id. A display name or a number from /mode could
    /// refer to another mode in this session.
    fn require_mode(&mut self, screen: &mut Output<'_, '_>, slot: usize) -> Result<bool> {
        let seat = self.seat(slot)?;
        let Some(mode) = self.review_mode(&seat.id).map(str::to_owned) else {
            self.unavailable(screen, &seat.id, &seat.title)?;
            return Ok(false);
        };
        let title = seat.title.clone();
        let Some(modes) = seat.modes.as_ref().filter(|m| m.offers(&mode)) else {
            screen.aside(&format!("({NOT_SENT}{title} does not offer the configured review mode {mode} in this session.)"))?;
            return Ok(false);
        };
        if modes.confirms(&mode) {
            return Ok(true);
        }
        if self.set_mode(screen, slot, &mode, true)?
            && self
                .seat(slot)?
                .modes
                .as_ref()
                .is_some_and(|m| m.confirms(&mode))
        {
            return Ok(true);
        }
        screen.aside(&format!(
            "({NOT_SENT}{title} did not confirm provider review mode {mode}.)"
        ))?;
        Ok(false)
    }

    pub(super) fn may_be_sent(&mut self, screen: &mut Output<'_, '_>, slot: usize) -> Result<bool> {
        if self.review_ready(self.seat(slot)?) {
            return Ok(true);
        }
        let id = self.seat(slot)?.id.clone();
        if !self.may_end_its(screen, slot)? {
            return Ok(false);
        }
        // A yes for the old session cannot cover what a new one needs.
        if self.seat(slot).is_err() {
            if let Some(new) = self.slot_of(&id) {
                let wanted = self.seat(new)?.signed();
                self.back();
                if self.current != new {
                    self.strays(wanted, false);
                    screen.aside(&format!(
                        "(nothing was sent, still {}. Resend with /reviewer @{} MESSAGE to check review mode in the new session.)",
                        self.working(), printable(&id)
                    ))?;
                } else {
                    screen.aside("(nothing was sent. Send the message again to check review mode in the new session.)")?;
                }
            }
            return Ok(false);
        }
        self.require_mode(screen, slot)
    }

    /// A session can report a different mode in an update or a late reply.
    pub(super) fn check_review(
        &mut self,
        screen: &mut Output<'_, '_>,
        turn: Option<&mut Turn>,
    ) -> Result<()> {
        if let Some(turn) = turn
            && !turn.cancelling
            && !self.review_ready(self.seat(turn.slot)?)
        {
            screen.note("(⚠ provider review mode lost. Asking the agent to stop.)")?;
            self.cancel(screen, turn)?;
        }
        Ok(())
    }

    /// Does what `/reviewer` with `rest` asks.
    pub(super) fn review(
        &mut self,
        screen: &mut Output<'_, '_>,
        rest: &str,
    ) -> Result<Option<Turn>> {
        let (word, behind) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        if word == "off"
            && (behind.trim().is_empty() || led(behind).is_some_and(|(_, m)| m.is_empty()))
        {
            return self.review_off(screen, behind.trim()).map(|()| None);
        }
        if rest.is_empty() {
            return self.tell_reviewers(screen).map(|()| None);
        }
        let (target, message) = match led(rest) {
            Some((name, message)) => {
                let Some(target) = self.resolve(screen, name)? else {
                    self.strays(format!("`@{}`", printable(name)), false);
                    return Ok(None);
                };
                let said = format!("@{name}");
                match self.one_alone(screen, target, &said, message)? {
                    Some(found) => found,
                    None => return Ok(None),
                }
            }
            None => {
                self.tell_mentions(screen, rest, None)?;
                (self.itself(self.current)?, rest)
            }
        };
        self.go_review(screen, &target, (message, None), true)
    }

    /// The agent in `slot`, as a line that names it would.
    fn itself(&self, slot: usize) -> Result<Target> {
        let seat = self.seat(slot)?;
        Ok(Target {
            id: seat.id.clone(),
            name: seat.title.clone(),
            model: None,
        })
    }

    /// Offer the provider's mode on an ordinary interactive review request.
    pub(super) fn go_to(
        &mut self,
        screen: &mut Output<'_, '_>,
        target: Target,
        message: &str,
        typed: bool,
        again: Option<usize>,
    ) -> Result<Option<Turn>> {
        let another = self
            .seat(self.current)
            .is_ok_and(|seat| seat.id != target.id);
        let could = self.place.reviews.is_some() && !self.reviews(&target.id);
        if another && could && asks_for_one(message) {
            let name = target.name.clone();
            match self.review_mode(&target.id) {
                Some(mode) if typed => {
                    let question = format!(
                        "? Use {name}'s provider review mode {mode}? yes requires it, no sends with normal permissions"
                    );
                    let asked = Asked::Review(target, message.to_owned(), again);
                    return self.ask(screen, &question, asked).map(|()| None);
                }
                Some(_) => screen.aside(&format!(
                    "(⚠ sending to {name} with normal permissions. Use /reviewer to require its provider review mode.)"
                ))?,
                None => screen.aside(&format!(
                    "(⚠ no provider review mode configured for {name}. This message uses normal permissions.)"
                ))?,
            }
        }
        self.go(screen, &target, message, again)
    }

    /// Send the ordinary message or require review mode, as the person chose.
    pub(super) fn go_review(
        &mut self,
        screen: &mut Output<'_, '_>,
        target: &Target,
        (message, again): (&str, Option<usize>),
        review: bool,
    ) -> Result<Option<Turn>> {
        if review && !self.begins_review(screen, target)? {
            return Ok(None);
        }
        self.go(screen, target, message, again)
    }

    /// Record the requirement only after the provider confirms the mode.
    fn begins_review(&mut self, screen: &mut Output<'_, '_>, target: &Target) -> Result<bool> {
        let (id, name) = (&target.id, &target.name);
        if self.reviews(id) {
            return Ok(true);
        }
        let Some(mode) = self.review_mode(id).map(str::to_owned) else {
            self.unavailable(screen, id, name)?;
            self.strays(self.called(target), false);
            return Ok(false);
        };
        let Some(slot) = self.reach(screen, target, NOT_SENT)? else {
            return Ok(false);
        };
        // A resumed session may already have work running. Drain its updates
        // before the check, then resolve the slot again in case of /stop.
        self.goes = Some(id.clone());
        let free = self.alone(screen, Some(slot), &MESSAGE);
        let free = free.and_then(|free| Ok(free && self.may_end_its(screen, slot)?));
        self.goes = None;
        if !free? {
            self.strays(self.called(target), false);
            return Ok(false);
        }
        let Some(slot) = self.slot_of(id) else {
            self.strays(self.called(target), false);
            return Ok(false);
        };
        if !self.require_mode(screen, slot)? {
            self.strays(self.called(target), false);
            return Ok(false);
        }
        // Show the first hand-off in the new role even in the same session.
        self.seat_mut(slot)?.standing.trusted = false;
        self.tell_all(
            screen,
            format!("The developer made {} a reviewer. Review without changing files, including through commands and child processes.", as_name(name)),
            "reviews",
            json!({ "agent": id, "on": true }),
        )?;
        screen.aside(&format!(
            "({name} reviews in provider mode {mode}. Read-only access depends on the provider. /reviewer off @{} ends the requirement.)",
            printable(id)
        ))?;
        Ok(true)
    }

    /// Says that nothing will tell whether files change during the review that a
    /// message to the agent `id` asks for, where it does and no snapshot shows
    /// what they are now: of each message `anew`, and as it is passed where that
    /// was not so before.
    pub(super) fn tells_unwatched(
        &mut self,
        screen: &mut Output<'_, '_>,
        id: &str,
        anew: bool,
    ) -> Result<()> {
        if !self.reviews(id) {
            return Ok(());
        }
        let unwatched = self.files.quiet().is_none();
        let said = std::mem::replace(&mut self.unwatched, unwatched) && !anew;
        if said || !unwatched {
            return Ok(());
        }
        let why = self.files.why();
        screen.aside(&format!(
            "(⚠ nothing here tells whether files change during the review: {why})"
        ))
    }

    /// Never raise permissions as a side effect of ending a review.
    fn review_off(&mut self, screen: &mut Output<'_, '_>, name: &str) -> Result<()> {
        let id = if name.is_empty() {
            let here = self.seat(self.current)?.id.clone();
            let mut all = self.record.reviewers.iter();
            match (self.reviews(&here), all.next(), all.next()) {
                (true, _, _) => here,
                (false, Some(only), None) => only.clone(),
                (false, None, _) => return self.tell_reviewers(screen),
                (false, Some(_), Some(_)) => {
                    screen.aside("(several agents review: /reviewer off @<name> says which)")?;
                    return self.tell_reviewers(screen);
                }
            }
        } else {
            match self.resolve(screen, name)? {
                Some(target) => target.id,
                None => return Ok(()),
            }
        };
        let name = self.title_of(&id);
        if !self.reviews(&id) {
            return screen.aside(&format!("({name} does not review here)"));
        }
        if let Some(slot) = self.slot_of(&id) {
            self.seat_mut(slot)?.standing.trusted = false;
        }
        self.tell_all(
            screen,
            format!(
                "The developer ended the review requirement for {}",
                as_name(&name)
            ),
            "reviews",
            json!({ "agent": id, "on": false }),
        )?;
        screen.aside(&format!("({name} no longer needs review mode. Its provider mode stays unchanged. Use /mode to choose another.)"))
    }

    fn tell_reviewers(&self, screen: &mut Output<'_, '_>) -> Result<()> {
        let all: Vec<_> = self
            .record
            .reviewers
            .iter()
            .map(|id| {
                let mode = self.review_mode(id).unwrap_or("unconfigured");
                format!("{} (@{}, {mode})", self.title_of(id), printable(id))
            })
            .collect();
        if all.is_empty() {
            return screen.aside("(nobody reviews here. /reviewer @<name> <message> requires a provider's read-only mode.)");
        }
        screen.aside(&format!(
            "(provider review mode required for {}. /reviewer off @<name> ends the requirement.)",
            all.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_asks_for_a_review_by_its_first_word() {
        for asks in [
            "Review the implementation against the plan.",
            "review: the diff",
            "Please review it",
            "**Review**",
        ] {
            assert!(asks_for_one(asks), "{asks}");
        }
        for asks_not in [
            "Address the review findings.",
            "Reviewer comments are in",
            "fix it, then review",
            "please",
            "",
        ] {
            assert!(!asks_for_one(asks_not), "{asks_not}");
        }
    }

    #[test]
    fn who_reviews_is_read_from_a_whole_row_alone() {
        let row = |reviews: Value| json!({ "told": "x", "reviews": reviews });
        assert_eq!(
            heeds(&row(json!({ "agent": "a", "on": true }))),
            Some(("a", true))
        );
        for other in [json!({ "agent": "a" }), json!({ "on": true }), json!("a")] {
            assert_eq!(heeds(&row(other)), None);
        }
    }
}
