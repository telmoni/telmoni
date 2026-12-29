//! What each agent says it used: tokens, its context, and its plan's limit.

use anyhow::Result;
use serde_json::Value;

use super::Chat;
use super::changes::some;
use super::screen::Screen;
use crate::acp::text;
use crate::text::printable;

/// What one agent has said of its use in this chat.
#[derive(Default)]
pub(super) struct Use {
    /// The agent's id, and its name as the chat shows it.
    id: String,
    title: String,
    /// The tokens of the turns that said what they used: all of them, then
    /// those in, out and cached.
    tokens: u64,
    input: u64,
    output: u64,
    cached: u64,
    /// How many turns said what they used, and how many did not.
    said: usize,
    unsaid: usize,
    /// The tokens in its context and the context's size, each as it last said.
    filled: Option<u64>,
    size: Option<u64>,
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
    /// The count among `all` of what the agent `id` used, begun
    /// if it has none.
    fn of<'a>(all: &'a mut Vec<Self>, id: &str, title: &str) -> Option<&'a mut Self> {
        let its = |used: &Self| used.id == id;
        if !all.iter().any(its) {
            all.push(Self {
                id: id.to_owned(),
                title: title.to_owned(),
                ..Self::default()
            });
        }
        all.iter_mut().find(|used| its(used))
    }

    /// Keeps what a `usage_update` heard at `now` carries: how full the
    /// context is, and the plan's limit. ⚠ The protocol has no place for a
    /// plan's limit: Claude Code's adapter says, under a key of its own.
    pub(super) fn heard(&mut self, update: &Value, now: u64) {
        // What a v2 agent leaves out has not changed.
        for (key, tokens) in [("used", &mut self.filled), ("size", &mut self.size)] {
            if let Some(said) = update.get(key) {
                *tokens = said.as_u64();
            }
        }
        let limit = update
            .get("_meta")
            .and_then(|meta| meta.get("_claude/rateLimit"));
        let Some((limit, name)) =
            limit.and_then(|limit| Some((limit, text(limit, "rateLimitType")?)))
        else {
            return;
        };
        let window = limit.get("unifiedWindows").and_then(|all| all.get(name));
        // Beside the limit's name where it tells of no others.
        let said = |key| window.and_then(|window| window.get(key)).or(limit.get(key));
        self.plan = Some(Plan {
            limit: name.replace('_', " "),
            used: said("utilization").and_then(Value::as_f64),
            resets: said("resetsAt").and_then(Value::as_u64),
            heard: now,
        });
    }

    /// Counts a turn that ended saying `usage` of what it used, or nothing.
    /// Its tokens when it said: all of them, then those in, out and cached.
    /// ⚠ The published protocol has no such field. A draft had it, and agents
    /// still send it to a client that did not ask for what took its place.
    fn count(&mut self, usage: Option<&Value>) -> Option<[u64; 4]> {
        let said = usage.and_then(|usage| {
            let part = |key| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
            Some([
                usage.get("totalTokens")?.as_u64()?,
                part("inputTokens"),
                part("outputTokens"),
                part("cachedReadTokens").saturating_add(part("cachedWriteTokens")),
            ])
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

impl Chat<'_> {
    /// The count of what the agent in `slot` says it uses as the writer,
    /// begun if it has none.
    pub(super) fn used_by(&mut self, slot: usize) -> Option<&mut Use> {
        let seat = self.seat(slot).ok()?;
        let (id, title) = (seat.id.clone(), seat.title.clone());
        Use::of(&mut self.used, &id, &title)
    }

    /// Counts the turn of the agent in `slot` that ended, at `now` in seconds
    /// since 1970, having used `usage` where the agent said. The line for it
    /// then: its tokens, the chat's so far, and the agent's plan's limit as
    /// last said.
    pub(super) fn turn_used(
        &mut self,
        slot: usize,
        usage: Option<&Value>,
        now: u64,
    ) -> Option<String> {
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
            let (name, what) = (used.title.clone(), "turn");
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
            if let (Some(filled), Some(size)) = (used.filled, used.size) {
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
