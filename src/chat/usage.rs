//! What each agent said it used, as the writer, in reviews and in runs.

use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde_json::Value;

use super::changes::some;
use super::{Chat, Ended, Screen};
use crate::acp::protocol;
use crate::output::printable;
use crate::text;

/// What an agent's use is counted as: each is counted apart.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Role {
    /// Its turns in the chat.
    #[default]
    Writer,
    /// Its reviews.
    Reviewer,
    /// Its turns in runs.
    Runner,
}

/// What one agent has said of its use in this chat: as the writer, in its
/// reviews, or in its runs, each counted apart.
#[derive(Default)]
pub(super) struct Use {
    /// The agent's id, and its name as the chat shows it.
    pub(super) id: String,
    title: String,
    pub(super) role: Role,
    /// The tokens of the turns that said what they used: all of them, then
    /// those in, out and cached.
    pub(super) tokens: u64,
    input: u64,
    output: u64,
    cached: u64,
    /// How many turns said what they used, and how many did not.
    pub(super) said: usize,
    pub(super) unsaid: usize,
    /// The tokens in its context and the context's size, as it last said.
    context: Option<(u64, u64)>,
    plan: Option<Plan>,
}

/// A plan's limit as an agent reports it.
struct Plan {
    /// Which limit, in the agent's words.
    limit: String,
    /// How much of it is used, from 0 to 1.
    used: Option<f64>,
    /// When it resets, in seconds since 1970.
    resets: Option<u64>,
    /// When the agent said so, in seconds since 1970.
    heard: u64,
}

impl Plan {
    /// The limit in a few words, at `now` in seconds since 1970: how much
    /// of it is used, and how long until it resets.
    fn line(&self, now: u64) -> String {
        let mut line = String::new();
        if let Some(used) = self.used {
            line.push_str(&format!("{:.0}% of ", used * 100.0));
        }
        line.push_str(&format!("the {} limit", printable(&self.limit)));
        if let Some(left) = self.resets.and_then(|resets| resets.checked_sub(now)) {
            line.push_str(&format!(", resets in {}", span(left)));
        }
        line
    }
}

impl Use {
    /// The count among `all` of what the agent `id` used as `role`, begun
    /// if it has none.
    pub(super) fn of<'a>(
        all: &'a mut Vec<Self>,
        id: &str,
        title: &str,
        role: Role,
    ) -> Option<&'a mut Self> {
        let its = |used: &Self| used.id == id && used.role == role;
        if !all.iter().any(its) {
            all.push(Self {
                id: id.to_owned(),
                title: title.to_owned(),
                role,
                ..Self::default()
            });
        }
        all.iter_mut().find(|used| its(used))
    }

    /// Keeps what a `usage_update` heard at `now` carries: how full the
    /// context is, and the plan's limit. ⚠ The protocol has no place for a
    /// plan's limit: Claude Code's adapter says, under a key of its own.
    pub(super) fn heard(&mut self, update: &protocol::UsageUpdate, now: u64) {
        self.context = Some((update.used, update.size));
        self.limit(update.meta.as_ref(), now);
    }

    pub(super) fn incomplete(&mut self, meta: Option<&protocol::Meta>, now: u64) {
        self.context = None;
        self.limit(meta, now);
    }

    fn limit(&mut self, meta: Option<&protocol::Meta>, now: u64) {
        let limit = meta.and_then(|meta| meta.get(crate::acp::PLAN_LIMIT));
        if limit.is_some_and(Value::is_null) {
            self.plan = None;
            return;
        }
        let Some((limit, name)) =
            limit.and_then(|limit| Some((limit, text(limit, "rateLimitType")?)))
        else {
            return;
        };
        let window = limit.get("unifiedWindows").and_then(|all| all.get(name));
        self.plan = Some(Plan {
            limit: name.replace('_', " "),
            used: window
                .and_then(|window| window.get("utilization"))
                .and_then(Value::as_f64),
            resets: window
                .and_then(|window| window.get("resetsAt"))
                .or(limit.get("resetsAt"))
                .and_then(Value::as_u64),
            heard: now,
        });
    }

    /// What it said it used in a few words, where it said anything: its
    /// tokens over its turns, or reviews, as `what` names them, and how full
    /// its context is.
    pub(super) fn short(&self, what: &str) -> Option<String> {
        let mut parts = Vec::new();
        if self.said > 0 {
            let said = some(self.said, what);
            parts.push(format!("{} tokens in {said}", count(self.tokens)));
        }
        if self.unsaid > 0 {
            parts.push(format!("{} said nothing", some(self.unsaid, what)));
        }
        if let Some((filled, size)) = self.context {
            parts.push(format!("context {} of {}", count(filled), count(size)));
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }

    /// Counts a turn that ended saying `usage` of what it used, or nothing.
    /// Its tokens when it said: all of them, then those in, out and cached.
    pub(super) fn count(&mut self, usage: Option<&protocol::Usage>) -> Option<[u64; 4]> {
        let said = usage.map(|usage| {
            let cached = usage.cached_read_tokens.unwrap_or(0);
            [
                usage.total_tokens,
                usage.input_tokens,
                usage.output_tokens,
                cached.saturating_add(usage.cached_write_tokens.unwrap_or(0)),
            ]
        });
        let Some([total, input, output, cached]) = said else {
            self.unsaid += 1;
            return None;
        };
        self.said += 1;
        self.tokens = self.tokens.saturating_add(total);
        self.input = self.input.saturating_add(input);
        self.output = self.output.saturating_add(output);
        self.cached = self.cached.saturating_add(cached);
        said
    }
}

/// Now, in seconds since 1970.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// A count of tokens in a few characters: 999, 17.2k, 1.3M.
pub(crate) fn count(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..999_950 => {
            let tenths = (tokens + 50) / 100;
            format!("{}.{}k", tenths / 10, tenths % 10)
        }
        _ => {
            let tenths = tokens.saturating_add(50_000) / 100_000;
            format!("{}.{}M", tenths / 10, tenths % 10)
        }
    }
}

/// A length of time in its two largest units: 2d 3h, 3h 20m, 12m.
fn span(seconds: u64) -> String {
    let (days, hours, minutes) = (
        seconds / 86_400,
        seconds % 86_400 / 3_600,
        seconds % 3_600 / 60,
    );
    match (days, hours) {
        (0, 0) => format!("{minutes}m"),
        (0, _) => format!("{hours}h {minutes}m"),
        _ => format!("{days}d {hours}h"),
    }
}

impl Chat<'_> {
    /// The count of what the agent in `slot` says it uses as the writer,
    /// begun if it has none.
    pub(super) fn used_by(&mut self, slot: usize) -> Option<&mut Use> {
        let seat = self.seat(slot).ok()?;
        let (id, title) = (seat.id.clone(), seat.title.clone());
        Use::of(&mut self.used, &id, &title, Role::Writer)
    }

    /// Counts the turn of the agent in `slot` that ended with `result`, at
    /// `now` in seconds since 1970. The line for it, when the agent said
    /// what the turn used: its tokens, the chat's so far, and the agent's
    /// plan's limit as last said.
    pub(super) fn turn_used(&mut self, slot: usize, result: &Ended, now: u64) -> Option<String> {
        let usage = result
            .as_ref()
            .ok()
            .and_then(|answer| answer.usage.as_ref());
        let [total, input, output, cached] = self.used_by(slot)?.count(usage)?;
        let mut line = format!(
            "({} tokens: {} in, {} out",
            count(total),
            count(input),
            count(output)
        );
        if cached > 0 {
            line.push_str(&format!(", {} cached", count(cached)));
        }
        let all = self.used.iter().map(|used| used.tokens);
        let all = all.fold(0, u64::saturating_add);
        let whole = if self.record.reopened {
            "since reopened"
        } else {
            "this chat"
        };
        line.push_str(&format!(" · {} {whole}", count(all)));
        if let Some(plan) = &self.used_by(slot)?.plan {
            line.push_str(&format!(" · plan: {}", plan.line(now)));
        }
        line.push(')');
        Some(line)
    }

    /// What each agent has said of its use in this chat, at `now` in
    /// seconds since 1970. ⚠ Only what an agent said is counted: a turn
    /// that said nothing is named as not counted, never guessed at, and a
    /// chat reopened says its count begins there.
    pub(super) fn usage(&self, screen: &mut Screen<'_, '_>, now: u64) -> Result<()> {
        if self.used.is_empty() {
            return screen.aside(if self.record.reopened {
                "(no agent has said anything of its use since this chat was reopened)"
            } else {
                "(no agent has said anything of its use in this chat yet)"
            });
        }
        let mut lines = Vec::new();
        let (mut all, mut unsaid) = (0u64, 0usize);
        for used in &self.used {
            let (name, what) = match used.role {
                Role::Writer => (used.title.clone(), "turn"),
                Role::Reviewer => (format!("{}, reviewing", used.title), "review"),
                Role::Runner => (format!("{}, in runs", used.title), "turn"),
            };
            let mut head = match (used.said, used.unsaid) {
                (0, 0) => format!("{name}: no {what} has ended yet"),
                (0, unsaid) => format!(
                    "{name}: not counted: {} that said nothing",
                    some(unsaid, what)
                ),
                (said, _) => format!(
                    "{name}: {} tokens in {}: {} in, {} out",
                    count(used.tokens),
                    some(said, what),
                    count(used.input),
                    count(used.output)
                ),
            };
            if used.cached > 0 {
                head.push_str(&format!(", {} cached", count(used.cached)));
            }
            lines.push((head, false));
            if used.said > 0 && used.unsaid > 0 {
                let more = some(used.unsaid, what);
                lines.push((format!("    not counted: {more} that said nothing"), false));
            }
            if let Some((filled, size)) = used.context {
                let (filled, size) = (count(filled), count(size));
                lines.push((format!("    context: {filled} of {size} tokens"), false));
            }
            if let Some(plan) = &used.plan {
                let said = match now.saturating_sub(plan.heard) {
                    0..60 => "just now".to_owned(),
                    since => format!("{} ago", span(since)),
                };
                lines.push((format!("    plan: {}, said {said}", plan.line(now)), false));
            }
            all = all.saturating_add(used.tokens);
            unsaid += used.unsaid;
        }
        if self.used.iter().any(|used| used.said > 0) {
            let rest = if unsaid > 0 {
                ", not counting what was not said"
            } else {
                ""
            };
            lines.push((format!("In all: {} tokens{rest}", count(all)), false));
        }
        if self.record.reopened {
            let since = "Counted since this chat was reopened: what was used before is not kept.";
            lines.push((since.to_owned(), false));
        }
        screen.listed(&lines)
    }
}
