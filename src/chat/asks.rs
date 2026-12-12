//! An agent's permission request, shown to the person and answered by them.

use std::time::Instant;

use anyhow::Result;
use serde_json::Value;

use super::{Chat, Screen, TOO_SOON, Tool, Turn, by_number, command};
use crate::acp::protocol;

/// An agent's request for permission, with the answers it offers.
pub(super) struct Ask {
    pub(super) id: Value,
    pub(super) title: String,
    /// Each option's id, name and kind.
    pub(super) options: Vec<(String, String, String)>,
    /// When it was shown to the person, once it has been.
    pub(super) shown: Option<Instant>,
    /// Where it came among the requests the chat has taken in.
    pub(super) order: usize,
}

impl Ask {
    /// The request `id` in `params`, named by the command it would run when
    /// that is known, from the request or from `called`, the tool call it is
    /// about as the chat has seen it; a title can be as bare as "Terminal".
    pub(super) fn new(
        id: Value,
        request: &protocol::RequestPermissionRequest,
        called: Option<&Tool>,
    ) -> Self {
        let call = &request.tool_call.fields;
        let command = match call.raw_input.as_ref() {
            Some(Value::Null) => None,
            input => command(input).or_else(|| called.and_then(|tool| tool.command.as_deref())),
        };
        let named = call
            .title
            .as_deref()
            .or_else(|| called.map(|tool| tool.title.as_str()))
            .filter(|title| !title.is_empty());
        let title = match (command, named) {
            (Some(command), Some(title)) if title.ends_with(&format!(" · $ {command}")) => {
                title.to_owned()
            }
            (Some(command), _) => format!("$ {command}"),
            (None, Some(title)) => title.to_owned(),
            (None, None) => "something it did not name".to_owned(),
        };
        let kind = |option: &protocol::PermissionOption| match option.kind {
            protocol::PermissionOptionKind::AllowOnce => "allow_once",
            protocol::PermissionOptionKind::AllowAlways => "allow_always",
            protocol::PermissionOptionKind::RejectOnce => "reject_once",
            protocol::PermissionOptionKind::RejectAlways => "reject_always",
            _ => "",
        };
        let options = request
            .options
            .iter()
            .map(|option| {
                let id = option.option_id.to_string();
                (id, option.name.clone(), kind(option).to_owned())
            })
            .collect();
        Self {
            id,
            title,
            options,
            shown: None,
            order: 0,
        }
    }

    /// The id of the option `line` picks, the request having been shown
    /// long enough to be read: else why it picks none is said.
    pub(super) fn answered(&self, screen: &mut Screen<'_, '_>, line: &str) -> Result<Option<&str>> {
        if self
            .shown
            .is_none_or(|shown| shown.elapsed() < screen.settle)
        {
            screen.aside(TOO_SOON)?;
            return Ok(None);
        }
        let option = self.chosen(line);
        if option.is_none() {
            screen.aside("(answer with one of the numbers)")?;
        }
        Ok(option)
    }

    /// The id of the option `line` picks: its number, or `y`, `a` or `n` for
    /// the first that allows once, allows always or rejects.
    fn chosen(&self, line: &str) -> Option<&str> {
        let line = line.trim().to_ascii_lowercase();
        let by_kind = |kind: &str| self.options.iter().find(|option| option.2 == kind);
        let option = match line.as_str() {
            "y" | "yes" => by_kind("allow_once"),
            "a" | "always" => by_kind("allow_always"),
            "n" | "no" => by_kind("reject_once"),
            number => by_number(&self.options, number),
        };
        option.map(|option| option.0.as_str())
    }
}

impl Chat<'_> {
    /// Whether a permission request waits for the person, a turn's or a
    /// run's.
    pub(super) fn asking(&self, turn: Option<&Turn>) -> bool {
        turn.is_some_and(|turn| !turn.asks.is_empty()) || !self.asks.is_empty()
    }

    /// Whether the permission request shown is a run's.
    pub(super) fn run_asks(&self) -> bool {
        let shown = |(_, ask): &(usize, Ask)| ask.shown.is_some();
        self.asks.front().is_some_and(shown)
    }

    /// When the permission request that is shown was, a turn's or a run's.
    pub(super) fn ask_shown(&self, turn: Option<&Turn>) -> Option<Instant> {
        let theirs = turn.and_then(|turn| turn.asks.front());
        let shown = theirs.and_then(|ask| ask.shown);
        shown.or_else(|| self.asks.front().and_then(|(_, ask)| ask.shown))
    }

    /// Shows the permission request that has waited longest, when none is
    /// shown: a turn's, or a run's once no yes or no is asked. ⚠ One at a
    /// time, so a line answers the request it was typed under.
    pub(super) fn show_ask(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: Option<&mut Turn>,
    ) -> Result<()> {
        let theirs = turn.and_then(|turn| turn.asks.front_mut());
        let run = match self.pending {
            Some(_) => None,
            None => self.asks.front_mut().map(|(_, ask)| ask),
        };
        let next = match (theirs, run) {
            (Some(theirs), Some(run)) if theirs.shown.is_some() || run.shown.is_some() => {
                return Ok(());
            }
            (Some(theirs), Some(run)) if run.order < theirs.order => run,
            (Some(one), _) | (None, Some(one)) => one,
            (None, None) => return Ok(()),
        };
        if next.shown.is_none() {
            screen.ask(next)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn asking(request: Value) -> protocol::RequestPermissionRequest {
        serde_json::from_value(request).unwrap()
    }

    /// A permission request is answered by number or by letter, and by
    /// nothing else.
    #[test]
    fn a_permission_answer_picks_an_option() {
        let ask = Ask::new(
            json!(7),
            &asking(json!({ "sessionId": "s1",
                "toolCall": { "toolCallId": "t1", "rawInput": { "command": "rm x" } }, "options": [
                { "optionId": "once", "name": "Allow", "kind": "allow_once" },
                { "optionId": "always", "name": "Always", "kind": "allow_always" },
                { "optionId": "no", "name": "Reject", "kind": "reject_once" },
            ]})),
            None,
        );
        assert_eq!(ask.title, "$ rm x");
        assert_eq!(ask.chosen(" 2 "), Some("always"));
        assert_eq!(ask.chosen("Y"), Some("once"));
        assert_eq!(ask.chosen("a"), Some("always"));
        assert_eq!(ask.chosen("no"), Some("no"));
        for other in ["", "0", "4", "maybe", "-1"] {
            assert_eq!(ask.chosen(other), None, "{other}");
        }
    }
}
