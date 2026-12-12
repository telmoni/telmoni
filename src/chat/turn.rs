//! One turn of an agent: what it asked and what it changed while it worked.

use std::collections::VecDeque;

use anyhow::Result;
use serde_json::Value;

use super::asks::Ask;
use super::screen::{Called, Screen, said_in};
use crate::acp;
use crate::acp::{Agent, protocol};

/// One prompt and what the agent does with it.
pub(super) struct Turn {
    /// The slot of the agent it is with.
    pub(super) slot: usize,
    /// The id of the `session/prompt` request that ends it.
    pub(super) request: u64,
    pub(super) task: String,
    /// Permission requests waiting for the person: the first is the one
    /// shown, when one of this turn's is.
    pub(super) asks: VecDeque<Ask>,
    pub(super) cancelling: bool,
    pub(super) handoff: bool,
    pub(super) not_inserted: bool,
    /// What the agent has said in it.
    pub(super) said: String,
    /// The files it has changed, as it said.
    pub(super) files: Vec<String>,
}

impl Turn {
    pub(super) fn new(slot: usize, request: u64, task: &str) -> Self {
        Self {
            slot,
            request,
            task: task.to_owned(),
            asks: VecDeque::new(),
            cancelling: false,
            handoff: false,
            not_inserted: false,
            said: String::new(),
            files: Vec::new(),
        }
    }

    /// Keeps what `update` adds to the turn's record: its text, and the
    /// files a change names.
    pub(super) fn heard(&mut self, update: &protocol::SessionUpdate) {
        said_in(&mut self.said, update);
        let mut remember = |path: &str| {
            if !self.files.iter().any(|file| file == path) {
                self.files.push(path.to_owned());
            }
        };
        for part in Called::of(update).map_or_default(|called| called.content) {
            match part {
                protocol::ToolCallContent::Diff(diff) => remember(&diff.path.to_string_lossy()),
                protocol::ToolCallContent::Content(content) => {
                    if let Some(paths) = content
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.get(acp::CHANGE_PATHS))
                        .and_then(Value::as_array)
                    {
                        for path in paths.iter().filter_map(Value::as_str) {
                            remember(path);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Takes `line` as the answer to the request shown, or shows it again.
    /// ⚠ Never to one not yet shown: the chat shows the next that waits.
    pub(super) fn answer(
        &mut self,
        agent: &mut Agent,
        screen: &mut Screen<'_, '_>,
        line: &str,
    ) -> Result<()> {
        let Some(ask) = self.asks.front() else {
            return Ok(());
        };
        let Some(option) = ask.answered(screen, line)? else {
            return Ok(());
        };
        agent.respond(&ask.id, acp::selected(option))?;
        self.asks.pop_front();
        Ok(())
    }

    pub(super) fn refuse_all(&mut self, agent: &mut Agent) -> Result<()> {
        for ask in self.asks.drain(..) {
            agent.respond(&ask.id, acp::cancelled())?;
        }
        Ok(())
    }
}
