//! An agent's permission request, shown to the person and answered by them.

use std::time::Instant;

use anyhow::Result;
use serde_json::Value;

use super::screen::tool_label;
use super::{Chat, Drawing, Screen, TOO_SOON, Turn, by_number};
use crate::acp::protocol::{self, PermissionOptionKind};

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
    /// Prefer the command because the title can be as bare as "Terminal".
    pub(super) fn new(
        id: Value,
        request: &protocol::RequestPermissionRequest,
        drawing: &mut Drawing,
    ) -> Self {
        let tool = drawing.tool_called(&request.tool_call);
        let named = (!tool.title.is_empty()).then_some(tool.title.as_str());
        let title = match (tool.command.as_deref(), named) {
            (Some(command), Some(title)) if title.ends_with(&format!(" · $ {command}")) => {
                tool_label(title)
            }
            (Some(command), _) => format!("$ {}", tool_label(command)),
            (None, Some(title)) => tool_label(title),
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
            &mut Drawing::default(),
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
        let ask = Ask::new(json!(1), &request, &mut Drawing::default());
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
        let mut drawing = Drawing::default();
        let mut prompt = |input| {
            request.tool_call.fields.raw_input = input;
            Ask::new(json!(1), &request, &mut drawing).title
        };
        for input in [
            Value::Null,
            json!({"command":""}),
            json!({"path":"notes.txt"}),
        ] {
            assert_eq!(prompt(Some(json!({"command":"previous"}))), "$ previous");
            assert_eq!(prompt(None), "$ previous");
            assert_eq!(prompt(Some(json!({"command":"current"}))), "$ current");
            assert_eq!(prompt(None), "$ current");
            assert_eq!(prompt(Some(input)), "Terminal");
            assert_eq!(prompt(None), "Terminal");
        }
    }
}
