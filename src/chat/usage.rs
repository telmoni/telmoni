//! What each agent says it used: tokens, its context, and its plan's limit.

use anyhow::Result;

use super::Chat;
use super::changes::some;
use super::screen::Screen;
use super::sessions::Filled;
use crate::acp::event::{Context, Limit, Tokens};
use crate::text::printable;

/// About how many characters of text one token is.
const CHARACTERS: u64 = 4;

/// What one agent has said of its use in this chat.
#[derive(Default)]
pub(super) struct Use {
    /// The agent's id, and its name as the chat shows it.
    id: String,
    title: String,
    /// What it used in the turns that said so, and beside its turns.
    pub(super) tokens: Tokens,
    /// How many turns said what they used, and how many did not.
    said: usize,
    unsaid: usize,
    /// Its context, as it last said.
    pub(super) context: Context,
    /// Whether that is from before the chat was reopened.
    earlier: bool,
    plan: Option<Plan>,
    /// Whether its plan refused what the turn that goes on asked for; whether
    /// that was the last word on it; and whether the person was told.
    refused: bool,
    at_limit: bool,
    told: bool,
}

/// A plan's limit, and when its agent said so, in seconds since 1970.
struct Plan {
    limit: Limit,
    heard: u64,
}

impl Plan {
    /// The limit in a few words, at `now` in seconds since 1970: how much
    /// of it is used, and how long until it resets.
    fn line(&self, now: u64) -> String {
        let Limit {
            name, used, resets, ..
        } = &self.limit;
        let mut line = String::new();
        if let Some(used) = used {
            line.push_str(&format!("{:.0}% of ", used * 100.0));
        }
        line.push_str(&format!("the {} limit", printable(name)));
        if let Some(left) = resets.and_then(|resets| resets.checked_sub(now)) {
            line.push_str(&format!(", resets in {}", span(left)));
        }
        line
    }

    /// Whether it allows no more at `now`, as far as its agent said.
    fn is_reached(&self, now: u64) -> bool {
        let Limit {
            used,
            resets,
            refused,
            ..
        } = &self.limit;
        let reached = *refused || used.is_some_and(|used| used >= 1.0);
        reached && resets.is_none_or(|resets| resets > now)
    }
}

impl Use {
    /// How many tokens its context has room for, of how many: none where its
    /// agent does not say.
    fn left(&self) -> Option<(u64, u64)> {
        let (used, size) = (self.context.used?, self.context.size?);
        (size > 0).then(|| (size.saturating_sub(used), size))
    }

    /// Whether all that was known of it is what the record had.
    fn is_bare(&self) -> bool {
        self.earlier
            && self.said + self.unsaid == 0
            && self.tokens.total.is_none()
            && self.plan.is_none()
    }

    /// Keeps what its agent says of its context now.
    pub(super) fn fills(&mut self, context: Context) {
        (self.context, self.earlier) = (context, false);
    }

    /// Keeps `limit`, of the plan it works on, as it said at `now`.
    pub(super) fn limit(&mut self, limit: Limit, now: u64) {
        self.refused = limit.refused;
        let plan = Plan { limit, heard: now };
        self.told &= plan.is_reached(now);
        self.plan = Some(plan);
    }

    /// Whether its plan refused what the turn that is over asked for.
    pub(super) fn refused(&mut self) -> bool {
        std::mem::take(&mut self.refused)
    }

    /// How far its plan is used where that allows no more at `now`, which the
    /// turn that is over `failed` for or not: once, but for each that fails.
    pub(super) fn reached(&mut self, now: u64, failed: bool) -> Option<String> {
        self.at_limit = failed;
        let plan = self.plan.as_ref().filter(|plan| plan.is_reached(now))?;
        let told = std::mem::replace(&mut self.told, true);
        (failed || !told).then(|| plan.line(now))
    }
}

impl Chat<'_> {
    /// The count of what the agent in `slot` says it uses as the writer,
    /// begun if it has none.
    pub(super) fn used_by(&mut self, slot: usize) -> Option<&mut Use> {
        let seat = self.seats.iter().find(|seat| seat.slot == slot)?;
        if !self.used.iter().any(|used| used.id == seat.id) {
            self.used.push(Use {
                id: seat.id.clone(),
                title: seat.title.clone(),
                ..Use::default()
            });
        }
        self.used.iter_mut().find(|used| used.id == seat.id)
    }

    /// Whether the agent `id` allows no more at `now`, as far as it said.
    pub(super) fn is_at_limit(&self, id: &str, now: u64) -> bool {
        let used = self.used.iter().find(|used| used.id == id);
        let plan = |used: &Use| used.plan.as_ref().is_some_and(|plan| plan.is_reached(now));
        used.is_some_and(|used| used.at_limit || plan(used))
    }

    /// What the agent `id` has told of its context is of a session it has no
    /// more.
    pub(super) fn begins_anew(&mut self, id: &str) {
        for used in self.used.iter_mut().filter(|used| used.id == id) {
            used.context = Context::default();
        }
        // Of one known only by what it said before there is nothing to tell.
        self.used.retain(|used| used.id != id || !used.is_bare());
    }

    /// The agent `id`, which the chat shows as `title`, goes on in the session
    /// it had: so does what it told of its context, which that was `filled` by.
    pub(super) fn resumes(&mut self, id: &str, title: &str, filled: Filled) {
        if self.context_of(id) != filled {
            self.recalls(id, filled);
        }
        for used in self.used.iter_mut().filter(|used| used.id == id) {
            title.clone_into(&mut used.title);
        }
    }

    /// Takes what the agent `id` said of its context from the record.
    fn recalls(&mut self, id: &str, filled: Filled) {
        let context = holding(filled);
        if let Some(used) = self.used.iter_mut().find(|used| used.id == id) {
            (used.context, used.earlier) = (context, true);
        } else if filled != Filled::default() {
            self.used.push(Use {
                id: id.to_owned(),
                title: self.title_of(id),
                context,
                earlier: true,
                ..Use::default()
            });
        }
    }

    /// Takes what each agent last said of its context from the record of a chat
    /// that is reopened, where the session that was said of can be too.
    pub(super) fn recall_contexts(&mut self) {
        for id in self.record.sessions.agents() {
            let kept = self.record.to_open(&id).map(|kept| kept.context);
            self.recalls(&id, kept.unwrap_or_default());
        }
    }

    /// What the agent `id` has said of its context.
    pub(super) fn context_of(&self, id: &str) -> Filled {
        let used = self.used.iter().find(|used| used.id == id);
        used.map_or_default(|used| (used.context.used, used.context.size))
    }

    /// How much of its context the agent `id` has left for `text`, where it
    /// has said. ⚠ How many tokens that takes is a guess, and told as one.
    pub(super) fn room(&self, id: &str, text: &str) -> Option<String> {
        let used = self.used.iter().find(|used| used.id == id)?;
        let (left, size) = used.left()?;
        let takes = text.chars().count() as u64 / CHARACTERS;
        let tight = if takes >= left / 2 { "⚠ " } else { "" };
        Some(format!(
            "({tight}that is about {} tokens, and {} has {} of {} left)",
            count(takes.max(1)),
            used.title,
            count(left),
            count(size)
        ))
    }

    /// Counts the turn of the agent in `slot` that ended, at `now` in seconds
    /// since 1970, having used `usage` where the agent said. The line for it
    /// then: its tokens, the chat's so far, and the agent's plan's limit as
    /// last said.
    pub(super) fn turn_used(
        &mut self,
        slot: usize,
        usage: Option<Tokens>,
        now: u64,
    ) -> Option<String> {
        let used = self.used_by(slot)?;
        let left = used.left();
        let said = usage.and_then(|tokens| Some((tokens.total?, tokens)));
        let Some((total, tokens)) = said else {
            used.unsaid += 1;
            // Its context alone is worth a line where it says no more.
            let (left, size) = left?;
            let (left, size) = (count(left), count(size));
            return Some(format!("(context: {left} of {size} tokens left)"));
        };
        used.said += 1;
        used.tokens.add(tokens);
        let mut line = format!(
            "({} tokens: {} in, {} out",
            count(total),
            count(tokens.input),
            count(tokens.output)
        );
        if tokens.cached > 0 {
            line.push_str(&format!(", {} cached", count(tokens.cached)));
        }
        let all = self.used.iter().filter_map(|used| used.tokens.total);
        let all = all.fold(0, u64::saturating_add);
        let whole = if self.record.reopened {
            "since reopened"
        } else {
            "this chat"
        };
        line.push_str(&format!(" · {} {whole}", count(all)));
        if let Some((left, _)) = left {
            line.push_str(&format!(" · context: {} left", count(left)));
        }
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
        // One number of its context says nothing by itself.
        let tells = |used: &&Use| !used.is_bare() || used.left().is_some();
        let told: Vec<&Use> = self.used.iter().filter(tells).collect();
        if told.is_empty() {
            return screen.aside(if self.record.reopened {
                "(no agent has said anything of its use since this chat was reopened)"
            } else {
                "(no agent has said anything of its use in this chat yet)"
            });
        }
        let mut lines = Vec::new();
        let (mut all, mut unsaid) = (0u64, 0usize);
        for used in told {
            let (name, what) = (used.title.clone(), "turn");
            let Tokens {
                total,
                input,
                output,
                cached,
            } = used.tokens;
            let total = total.unwrap_or_default();
            let mut head = match (used.said, used.unsaid) {
                (0, _) if total > 0 => format!(
                    "{name}: {} tokens beside its {what}s: {} in, {} out",
                    count(total),
                    count(input),
                    count(output)
                ),
                (0, 0) => format!("{name}: no {what} has ended yet"),
                (0, unsaid) => format!(
                    "{name}: not counted: {} that said nothing",
                    some(unsaid, what)
                ),
                (said, _) => format!(
                    "{name}: {} tokens in {}: {} in, {} out",
                    count(total),
                    some(said, what),
                    count(input),
                    count(output)
                ),
            };
            if cached > 0 {
                head.push_str(&format!(", {} cached", count(cached)));
            }
            lines.push((head, false));
            if total > 0 && used.unsaid > 0 {
                let more = some(used.unsaid, what);
                lines.push((format!("    not counted: {more} that said nothing"), false));
            }
            // One that is not started may not get that session back by now.
            let gone = used.earlier
                && !self.seats.iter().any(|seat| seat.id == used.id)
                && self.record.to_open(&used.id).is_none();
            let context = used.context.used.zip(used.context.size);
            if let Some((filled, size)) = context.filter(|_| !gone) {
                let left = count(size.saturating_sub(filled));
                let (filled, size) = (count(filled), count(size));
                let when = match used.earlier {
                    true => ", said before this chat was reopened",
                    false => "",
                };
                let line = format!("    context: {filled} of {size} tokens, {left} left{when}");
                lines.push((line, false));
            }
            if let Some(plan) = &used.plan {
                let said = ago(now.saturating_sub(plan.heard));
                lines.push((format!("    plan: {}, said {said}", plan.line(now)), false));
            }
            all = all.saturating_add(total);
            unsaid += used.unsaid;
        }
        if all > 0 || self.used.iter().any(|used| used.said > 0) {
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

/// A context so `filled`.
pub(super) fn holding((used, size): Filled) -> Context {
    Context {
        used,
        size,
        cost: None,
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

/// How long ago something was, `seconds` having gone by.
pub(super) fn ago(seconds: u64) -> String {
    match seconds {
        0..60 => "just now".to_owned(),
        seconds => format!("{} ago", span(seconds)),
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
