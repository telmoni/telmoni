//! What an agent asks to be allowed, and the person's answer to it.

use std::path::Path;
use std::time::Instant;

use anyhow::Result;
use serde_json::{Value, json};

use super::Chat;
use super::call::Call;
use super::changes::quoted;
use super::questions::{Line, permits};
use super::screen::Screen;
use super::turn::Turn;
use crate::acp::event::Permission;
use crate::acp::{AgentEvent, Process, text};

const PERMISSION: &str = "session/request_permission";

/// The answer to a permission request nobody will answer.
pub(super) static CANCELLED: std::sync::LazyLock<Value> =
    std::sync::LazyLock::new(|| json!({ "outcome": { "outcome": "cancelled" } }));

/// An agent's request for permission, with the answers it offers.
pub(super) struct Ask {
    pub(super) id: Value,
    /// The tool call it is about.
    pub(super) call: Call,
    /// The name of the agent that asks, or nothing, where that is one its
    /// agent has started.
    pub(super) by: Option<String>,
    /// What a v2 agent says of its asking: in a few words, then at length.
    pub(super) said: Vec<String>,
    /// Each option's id, name and kind.
    pub(super) options: Vec<(String, String, String)>,
    /// When it was shown to the person, once it has been.
    pub(super) shown: Option<Instant>,
    /// When the first version of a changed question appeared.
    earlier: Option<Instant>,
    /// Whether what it asks has changed since it was last shown.
    pub(super) changed: bool,
    /// The files it would replace without its agent having said so.
    pub(super) replaces: Vec<String>,
}

impl Ask {
    /// The request with all the client knows of its call so far.
    pub(super) fn new(request: Permission<'_>, call: Call) -> Self {
        let options = request
            .options()
            .map(|option| {
                (
                    option.id.to_owned(),
                    option.name.to_owned(),
                    option.kind.to_owned(),
                )
            })
            .collect();
        Self {
            id: request.id.clone(),
            call,
            by: request.by.map(str::to_owned),
            said: [request.title, request.description]
                .into_iter()
                .flatten()
                .map(str::trim)
                .filter(|said| !said.is_empty())
                .map(str::to_owned)
                .collect(),
            options,
            shown: None,
            earlier: None,
            changed: false,
            replaces: Vec::new(),
        }
    }

    /// Takes what `update` says of the call it is about. ⚠ A question stands
    /// for what it showed: where that is no longer what the call would do,
    /// it is shown again, and an answer to what it was is none.
    pub(super) fn hear(&mut self, update: &Value, cwd: &Path) {
        if self.call.id() != text(update, "toolCallId").unwrap_or_default() {
            return;
        }
        let before = self.shown.map(|_| self.call.described("", false));
        self.call.hear(update);
        if let Some(before) = before
            && (self.call.described("", false) != before
                || self.call.replaces(cwd) != self.replaces)
        {
            self.earlier = self.earlier.or(self.shown.take());
            self.changed = true;
        }
    }

    /// An answer to any version of this question must not become a message.
    pub(super) fn first_shown(&self) -> Option<Instant> {
        self.earlier.or(self.shown)
    }

    /// The option `line` picks: its number, or `y`, `a` or `n` for the one
    /// that allows once, allows always or rejects. ⚠ Where there are more
    /// than one of a kind, a letter says nothing of which.
    pub(super) fn chosen(&self, line: &str) -> Option<&(String, String, String)> {
        let line = line.trim().to_ascii_lowercase();
        let by_kind = |kind: &str| {
            let mut of_kind = self.options.iter().filter(|option| option.2 == kind);
            of_kind.next().filter(|_| of_kind.next().is_none())
        };
        match line.as_str() {
            "y" | "yes" => by_kind("allow_once"),
            "a" | "always" => by_kind("allow_always"),
            "n" | "no" => by_kind("reject_once"),
            number => number
                .parse::<usize>()
                .ok()
                .and_then(|number| number.checked_sub(1))
                .and_then(|index| self.options.get(index)),
        }
    }
}

impl Chat<'_> {
    /// Takes a request of the agent in `slot`: only what it asks permission
    /// for in its own turn is put to the person.
    pub(super) fn asks(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: Option<&mut Turn>,
        slot: usize,
        id: Value,
        method: &str,
        params: &Value,
    ) -> Result<()> {
        let nobody = self.input_closed;
        let Ok(seat) = self.seat_mut(slot) else {
            return Ok(());
        };
        let its = seat.session.is_of(params) && method == PERMISSION;
        let turn = turn.filter(|turn| turn.slot == slot && !turn.cancelling && its);
        let Some(turn) = turn else {
            turn_down(&mut seat.agent, &id, method);
            return Ok(());
        };
        let (call, by) = seat.session.asked(params);
        let of = text(&call, "toolCallId").unwrap_or_default();
        if nobody {
            turn.unmade(of);
            turn_down(&mut seat.agent, &id, method);
            return self.ahead(screen);
        }
        turn.begun = true;
        // ⚠ A call of an earlier turn may have had its id: what is said of it
        // from here on is of this one.
        seat.over.calls.remove(of);
        let request = Permission::new(&id, params, &call, by.as_deref());
        turn.proposed(request.call);
        let ask = Ask::new(request, screen.called(slot, &call)?);
        if ask.options.is_empty() {
            // Nothing the person could pick.
            turn.unmade(of);
            turn_down(&mut seat.agent, &ask.id, method);
            return screen.note("(the agent asked permission and offered no answer: refused)");
        }
        (self.report)(slot, AgentEvent::PermissionRequest(request));
        turn.asks.push_back(ask);
        Ok(())
    }

    /// Drops the request `id` for a permission, which the agent in `slot`
    /// takes back: answered as one nobody chose for, and said where the person
    /// had been asked.
    pub(super) fn taken_back(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: Option<&mut Turn>,
        slot: usize,
        id: &Value,
    ) -> Result<()> {
        let Some(turn) = turn.filter(|turn| turn.slot == slot) else {
            return Ok(());
        };
        let at = turn.asks.iter().position(|ask| ask.id == *id);
        let Some(ask) = at.and_then(|at| turn.asks.remove(at)) else {
            return Ok(());
        };
        let seat = self.seat_mut(slot)?;
        seat.agent.respond(&ask.id, CANCELLED.clone());
        let title = seat.title.clone();
        turn.unmade(ask.call.id());
        if ask.shown.is_some() {
            screen.settle()?;
            screen.aside(&format!("({title} took that question back)"))?;
            // An answer typed to it by now is no message.
            self.gone = ask.first_shown().or(self.gone);
        }
        Ok(())
    }

    /// Shows the permission request that has waited longest, when none is
    /// shown. ⚠ One at a time, so a line answers the request it was typed under.
    pub(super) fn show_ask(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: Option<&mut Turn>,
    ) -> Result<()> {
        let Some(turn) = turn else {
            return Ok(());
        };
        let next = turn.asks.front_mut().filter(|ask| ask.shown.is_none());
        let Some(next) = next else {
            return Ok(());
        };
        if !next.changed {
            self.ahead(screen)?;
        }
        next.replaces = next.call.replaces(self.place.cwd);
        // The screen only draws it: that it is shown, and its change told,
        // is marked here.
        next.shown = Some(screen.ask(next, &self.seat(turn.slot)?.title)?);
        next.changed = false;
        Ok(())
    }

    /// Drops the line that waits next where it is a script's yes, or the
    /// like, to the permission being asked for now, and says so. ⚠ It was
    /// written by nobody who had seen what is asked: it is no answer, and no
    /// message either, since the agent could take it for a yes to something
    /// else.
    fn ahead(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        self.gather();
        let ahead = |line: &mut Line| line.at.is_none() && permits(&line.text);
        let Some(line) = self.held.pop_front_if(ahead) else {
            return Ok(());
        };
        screen.aside(&format!(
            "(not sent: {}. It was there before the permission was asked for, and answers nothing)",
            quoted(&line.text)
        ))
    }
}

/// Answers the request `id` of `agent` that nobody will be asked: one for a
/// permission as not given, any other as a method this client has not.
pub(super) fn turn_down(agent: &mut Process, id: &Value, method: &str) {
    if method == PERMISSION {
        agent.respond(id, CANCELLED.clone());
    } else {
        agent.refuse(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A permission request is answered by number or by letter, and by
    /// nothing else.
    #[test]
    fn a_permission_answer_picks_an_option() {
        let params = json!({ "options": [
            { "optionId": "once", "name": "Allow", "kind": "allow_once" },
            { "optionId": "always", "name": "Always", "kind": "allow_always" },
            { "optionId": "no", "name": "Reject", "kind": "reject_once" },
        ]});
        let ask = Ask::new(
            Permission::new(&json!(7), &params, &Value::Null, None),
            Call::default(),
        );
        let chosen = |line| ask.chosen(line).map(|option| option.0.as_str());
        assert_eq!(chosen(" 2 "), Some("always"));
        assert_eq!(chosen("Y"), Some("once"));
        assert_eq!(chosen("a"), Some("always"));
        assert_eq!(chosen("no"), Some("no"));
        for other in ["", "0", "4", "maybe", "-1"] {
            assert_eq!(chosen(other), None, "{other}");
        }
    }

    /// Where two answers are of one kind, a letter picks neither: the first
    /// may allow far more than the person means.
    #[test]
    fn a_letter_picks_nothing_where_two_answers_are_of_its_kind() {
        let params = json!({ "options": [
            { "optionId": "server", "name": "Always, every tool", "kind": "allow_always" },
            { "optionId": "tool", "name": "Always, this tool", "kind": "allow_always" },
            { "optionId": "once", "name": "Allow", "kind": "allow_once" },
        ]});
        let ask = Ask::new(
            Permission::new(&json!(7), &params, &Value::Null, None),
            Call::default(),
        );
        let chosen = |line| ask.chosen(line).map(|option| option.0.as_str());
        for (line, picked) in [
            ("a", None),
            ("always", None),
            ("y", Some("once")),
            ("n", None),
            ("1", Some("server")),
            ("2", Some("tool")),
        ] {
            assert_eq!(chosen(line), picked, "{line}");
        }
    }
}
