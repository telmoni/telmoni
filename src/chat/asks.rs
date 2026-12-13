//! An agent's permission request, shown to the person and answered by them.

use std::time::Instant;

use anyhow::Result;
use serde_json::Value;

use super::{Chat, Screen, TOO_SOON, Tool, Turn, by_number};
use crate::acp::protocol::PermissionOptionKind;
use crate::acp::{protocol, tool_command};

/// An agent's request for permission, with the answers it offers.
pub(super) struct Ask {
    pub(super) id: Value,
    pub(super) title: String,
    pub(super) options: Vec<protocol::PermissionOption>,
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
            Some(input) => tool_command(input),
            None => called.and_then(|tool| tool.command.as_deref()),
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
        Self {
            id,
            title,
            options: request.options.clone(),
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
        let by_kind = |kind| self.options.iter().find(|option| option.kind == kind);
        let option = match line.as_str() {
            "y" | "yes" => by_kind(PermissionOptionKind::AllowOnce),
            "a" | "always" => by_kind(PermissionOptionKind::AllowAlways),
            "n" | "no" => by_kind(PermissionOptionKind::RejectOnce),
            number => by_number(&self.options, number),
        };
        option.map(|option| option.option_id.0.as_ref())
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

    /// A typed shortcut picks the first option of its kind and answers with the agent's own ID.
    #[test]
    fn shortcuts_use_the_first_matching_kind_and_keep_the_agents_option_ids() {
        let request = asking(json!({
            "sessionId":"s", "toolCall":{"toolCallId":"t"}, "options":[
                {"optionId":"never","kind":"reject_always","name":"No"},
                {"optionId":"first","kind":"allow_once","name":"Yes","_meta":{"test/key":1}},
                {"optionId":"second","kind":"allow_once","name":"Yes"}
            ]
        }));
        let ask = Ask::new(json!(1), &request, None);
        assert_eq!(ask.options, request.options);
        assert_eq!(ask.chosen("yes"), Some("first"));
        assert_eq!(ask.chosen("3"), Some("second"));
        assert_eq!(ask.chosen("no"), None);
        assert_eq!(ask.chosen("1"), Some("never"));
    }

    /// Replacement input must never revive an old command.
    #[test]
    fn a_cleared_tool_input_cannot_revive_a_previous_command() {
        let mut request = asking(json!({
            "sessionId":"s", "toolCall":{"toolCallId":"t","title":"Terminal"}, "options":[]
        }));
        let mut tool = Tool::default();
        tool.command = Some("previous".to_owned());
        let prompt = |request: &protocol::RequestPermissionRequest| {
            Ask::new(json!(1), request, Some(&tool)).title
        };
        assert_eq!(prompt(&request), "$ previous");
        request.tool_call.fields.raw_input = Some(json!({"command":"current"}));
        assert_eq!(prompt(&request), "$ current");
        for input in [
            Value::Null,
            json!({"command":""}),
            json!({"path":"notes.txt"}),
        ] {
            request.tool_call.fields.raw_input = Some(input);
            assert_eq!(prompt(&request), "Terminal");
        }
    }
}
