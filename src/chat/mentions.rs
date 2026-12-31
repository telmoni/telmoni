//! What an `@` in a line names: an agent or a model, which at the start of a
//! line is who the message goes to, or a file here.

use std::path::Path;

use anyhow::Result;

use super::Chat;
use super::files::inside;
use super::names::{Target, addressed};
use super::questions::{Asked, Line};
use super::screen::Screen;
use crate::text::printable;

/// What may stand right before an `@` that names something. ⚠ Behind anything
/// else it names nothing: an address has one too.
const BEFORE: [char; 6] = ['(', '[', '{', '"', '\'', '`'];

/// What may stand right behind a name and be no part of it.
const BEHIND: [char; 12] = [',', '.', ':', ';', '!', '?', ')', ']', '}', '"', '\'', '`'];

/// What a name behind an `@` is here, as far as the chat knows.
enum Named {
    /// An agent or a model: more than one where the name says no more.
    Agent(Vec<Target>),
    File,
    Nothing,
}

/// Who a line that begins with an `@` is for.
pub(super) enum Led<'l> {
    /// The agent or model and the message without its address.
    To(Target, &'l str),
    /// The agent working now, all of it: what it names is a file here.
    Here,
    /// Nobody yet: that was said, or is asked.
    Nowhere,
}

/// The name `line` begins with behind an `@`, and what follows it.
pub(super) fn led(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim().strip_prefix('@')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (name, message) = rest.split_at_checked(end)?;
    (!name.is_empty()).then_some((name, message.trim()))
}

/// The names behind each `@` in `text`, in order.
fn mentions(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace()
        .filter_map(|word| word.trim_start_matches(BEFORE).strip_prefix('@'))
        .filter(|name| !name.trim_end_matches(BEHIND).is_empty())
}

impl Chat<'_> {
    /// What `name`, behind an `@`, is here, and the name it is that by: what
    /// may follow one is taken off where it is nothing with that. ⚠ An agent
    /// comes before a file of its name, which `@./` before it names.
    fn by_at<'n>(&self, name: &'n str) -> (&'n str, Named) {
        let bare = name.trim_end_matches(BEHIND);
        for name in [name, bare] {
            let found = self.matching(name);
            if !found.is_empty() {
                return (name, Named::Agent(found));
            }
            if !name.is_empty() && self.place.cwd.join(name).symlink_metadata().is_ok() {
                return (name, Named::File);
            }
        }
        (bare, Named::Nothing)
    }

    /// Whether `line` begins with an `@` that names an agent or a model.
    pub(super) fn leads_away(&self, line: &str) -> bool {
        led(line).is_some_and(|(name, _)| matches!(self.by_at(name).1, Named::Agent(_)))
    }

    /// Who `line` is for, where it begins with an `@`: none where it does not.
    /// One that names neither an agent nor a file goes nowhere before the
    /// person says so: it may be a slip in the name of who it was for.
    pub(super) fn led<'l>(
        &mut self,
        screen: &mut Screen<'_, '_>,
        line: &'l Line,
    ) -> Result<Option<Led<'l>>> {
        let Some((name, message)) = led(&line.text) else {
            return Ok(None);
        };
        let (name, found) = match self.by_at(name) {
            (_, Named::File) => return Ok(Some(Led::Here)),
            (name, Named::Agent(found)) => (name, found),
            (name, Named::Nothing) => match self.find(screen, name)? {
                Some(found) => (name, found),
                None => {
                    self.strays(format!("`@{}`", printable(name)), false);
                    return Ok(Some(Led::Nowhere));
                }
            },
        };
        if found.is_empty() {
            self.ask_as_it_is(screen, name, line)?;
            return Ok(Some(Led::Nowhere));
        }
        let Some(target) = self.one_of(screen, name, &found, '@')? else {
            self.strays(format!("`@{}`", printable(name)), false);
            return Ok(Some(Led::Nowhere));
        };
        let alone = self.one_alone(screen, target, &format!("@{name}"), message)?;
        Ok(Some(match alone {
            Some((target, message)) => Led::To(target, message),
            None => Led::Nowhere,
        }))
    }

    /// `target`, the one that a line names as `said`, and its `message` without
    /// the names before that, by either sign, which mean the same agent: the
    /// model that one of them names is meant. None where one means another,
    /// which is said: a message goes to one at a time.
    pub(super) fn one_alone<'l>(
        &mut self,
        screen: &mut Screen<'_, '_>,
        mut target: Target,
        said: &str,
        mut message: &'l str,
    ) -> Result<Option<(Target, &'l str)>> {
        // Keep the @ names even when a slash command or another alias came first.
        let mut names: Vec<_> = said.strip_prefix('@').into_iter().collect();
        loop {
            let seated = self
                .slot_of(&target.id)
                .and_then(|slot| self.seat(slot).ok());
            let (sign, name, found, rest) = if let Some((name, rest)) = led(message) {
                let (name, Named::Agent(found)) = self.by_at(name) else {
                    break;
                };
                if !names.contains(&name) {
                    names.push(name);
                }
                ('@', name, found, rest)
            } else if let Some((name, rest)) = addressed(message)
                // ⚠ One of its own commands goes to it whoever has that name.
                && !seated.is_some_and(|seat| seat.takes(message))
            {
                ('/', name, self.matching(name), rest)
            } else {
                break;
            };
            if found.is_empty() {
                break;
            }
            let other = |next: &Target| {
                let models = next.model.as_ref().zip(target.model.as_ref());
                next.id != target.id || models.is_some_and(|(next, its)| next != its)
            };
            if found.iter().any(other) {
                screen.aside(&format!(
                    "(a message goes to one agent at a time: begin it with {} or with \
                     {sign}{}, not both; nothing was sent)",
                    printable(said),
                    printable(name)
                ))?;
                self.strays(format!("`{}`", printable(said)), false);
                return Ok(None);
            }
            let Some(next) = self.one_of(screen, name, &found, sign)? else {
                self.strays(format!("`{}`", printable(said)), false);
                return Ok(None);
            };
            if next.model.is_some() {
                target = next;
            }
            message = rest;
        }
        if !message.is_empty() {
            self.tell_mentions(screen, message, Some((&target, &names)))?;
        }
        Ok(Some((target, message)))
    }

    /// Asks whether `line`, which begins with a `name` that is nobody's here,
    /// is a message for the agent working now all the same. ⚠ What a pipe
    /// sends goes nowhere, as where it names an agent there is none of.
    fn ask_as_it_is(&mut self, screen: &mut Screen<'_, '_>, name: &str, line: &Line) -> Result<()> {
        let name = printable(name);
        if line.at.is_none() {
            screen.aside(&format!(
                "(no agent, model or file here is called `{name}`: /model lists the agents; \
                 nothing was sent)"
            ))?;
            self.strays(format!("`@{name}`"), false);
            return Ok(());
        }
        let here = self.here();
        let question = format!(
            "? `@{name}` names no agent, model or file here. Send your message to {here} as it \
             is? yes sends it; no drops it"
        );
        let asked = Asked::AsItIs(self.current, line.text.clone(), format!("`@{name}`"));
        self.ask(screen, &question, asked)
    }

    /// Says what each `@` in `message` names before that is sent, `to` whom it
    /// goes first where a name before it said so. What is neither an agent nor
    /// looks like a file is only text.
    pub(super) fn tell_mentions(
        &self,
        screen: &mut Screen<'_, '_>,
        message: &str,
        to: Option<(&Target, &[&str])>,
    ) -> Result<()> {
        let mut told: Vec<String> = Vec::new();
        if let Some((target, names)) = to {
            for name in names {
                let shown = printable(name);
                told.push(format!("@{shown} is the agent {}", self.called(target)));
                if self.place.cwd.join(name).symlink_metadata().is_ok() {
                    told.push(format!("@./{shown} is what has that name here"));
                }
            }
        }
        for name in mentions(message) {
            let (name, named) = self.by_at(name);
            let shown = printable(name);
            let line = match named {
                Named::Agent(found) => match found.as_slice() {
                    [one] => {
                        let called = self.called(one);
                        format!("@{shown} is the agent {called}, only named in the text")
                    }
                    _ => continue,
                },
                Named::File => format!("@{shown} is {}", what(self.place.cwd, name)),
                Named::Nothing if name.contains(['/', '.']) => {
                    format!("@{shown} is no file here")
                }
                Named::Nothing => continue,
            };
            if !told.contains(&line) {
                told.push(line);
            }
        }
        if told.is_empty() {
            return Ok(());
        }
        let notice = format!("({})", told.join("; "));
        if let Some(live) = screen.live {
            live.preview(&notice)?;
            return Ok(());
        }
        screen.aside(&notice)
    }
}

/// What `name` is that the folder `cwd` has.
fn what(cwd: &Path, name: &str) -> &'static str {
    let at = cwd.join(name);
    match (at.is_dir(), inside(cwd, &at).is_some() || at == cwd) {
        (true, true) => "a folder here",
        (false, true) => "a file here",
        (true, false) => "a folder outside this one",
        (false, false) => "a file outside this folder",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name behind an `@` ends with its word, and only one that begins a
    /// line says who that is for.
    #[test]
    fn only_a_word_that_begins_with_an_at_sign_names_something() {
        assert_eq!(led("  @codex  fix it "), Some(("codex", "fix it")));
        assert_eq!(led("@codex"), Some(("codex", "")));
        assert_eq!(led("@codex, fix it"), Some(("codex,", "fix it")));
        for none in ["ask @codex", "@ codex", "@", "a@b.com hello", ""] {
            assert_eq!(led(none), None, "{none:?}");
        }
        let named = |text| mentions(text).collect::<Vec<_>>();
        assert_eq!(
            named("@a and (@src/b.rs), \"@c\" but not d@e.com or @ or @,"),
            ["a", "src/b.rs),", "c\""]
        );
    }
}
