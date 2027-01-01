//! The chat's messages by their numbers: listed, shown, pinned, noted and
//! left out of what an agent is told.

use std::collections::BTreeSet;

use anyhow::Result;
use serde_json::{Value, json};

use super::Chat;
use super::brief::{Changed, no_longer_stands};
use super::changes::{quoted, some};
use super::notes::{
    About, Asks, Deed, Found, Kept, Note, Said, Standing, both_ends, explained, marked, message,
    sourced,
};
use super::record::{Entry, Record, Told};
use super::screen::{Screen, lines, plain};
use crate::text::{cut_to, printable};

/// The most messages listed at once, and how much of each.
const LISTED: usize = 20;
const GLIMPSE: usize = 90;

/// The most notes listed that no longer stand.
const PAST: usize = 10;

/// What is kept from agents, as the person said, in the order they did.
#[derive(Default)]
pub(super) struct Hidden {
    rules: Vec<Rule>,
    /// While the copy an agent reads is written: what waits for a yes before
    /// it is told that.
    waiting: BTreeSet<usize>,
}

/// One message kept from one agent, or from all, or no longer kept.
struct Rule {
    number: usize,
    /// The agent's id; none for all of them.
    agent: Option<String>,
    hidden: bool,
}

impl Hidden {
    /// Takes in a line of the chat's record, as it is written or read again.
    pub(super) fn heed(&mut self, row: &Value) {
        for (key, hidden) in [("hide", true), ("show", false)] {
            let numbers = row.get(key).and_then(Value::as_array);
            let numbers = numbers.into_iter().flatten().filter_map(Value::as_u64);
            let agents: Vec<Option<String>> = match row.get("for").and_then(Value::as_array) {
                Some(ids) => ids
                    .iter()
                    .filter_map(|id| Some(Some(id.as_str()?.to_owned())))
                    .collect(),
                None => vec![None],
            };
            for number in numbers.filter_map(|number| usize::try_from(number).ok()) {
                self.rules.extend(agents.iter().map(|agent| Rule {
                    number,
                    agent: agent.clone(),
                    hidden,
                }));
            }
        }
    }

    /// Whether the message `number` is kept from the agent `id`: as was last
    /// said of the two, or of it and every agent.
    pub(super) fn from(&self, number: usize, id: &str) -> bool {
        let of = |rule: &&Rule| {
            rule.number == number && rule.agent.as_deref().is_none_or(|agent| agent == id)
        };
        self.waiting.contains(&number)
            || self.rules.iter().rfind(of).is_some_and(|rule| rule.hidden)
    }

    /// Keeps the messages `numbers` from every agent too, until this is called
    /// with none: for one copy to be written by the rules all else goes by.
    pub(super) fn wait_for(&mut self, numbers: BTreeSet<usize>) {
        self.waiting = numbers;
    }

    /// The rows that say of the message `number` what was said of the one `of`.
    fn as_was(&self, number: usize, of: usize) -> Vec<Value> {
        let said = self.rules.iter().filter(|rule| rule.number == of);
        let rows = said.map(|rule| {
            let key = if rule.hidden { "hide" } else { "show" };
            json!({ key: [number], "for": rule.agent.as_ref().map(|id| [id]) })
        });
        rows.collect()
    }

    /// The messages that anything was said of, by their numbers.
    pub(super) fn numbers(&self) -> BTreeSet<usize> {
        self.rules.iter().map(|rule| rule.number).collect()
    }

    /// The agents that have been kept from the message `number`, or let have
    /// it again, by their ids: none among them stands for all.
    fn named(&self, number: usize) -> impl Iterator<Item = Option<&str>> {
        let of = self.rules.iter().filter(move |rule| rule.number == number);
        of.map(|rule| rule.agent.as_deref())
    }
}

impl Record {
    /// Whether the message `number` is one that `kept` holds of, or is only
    /// word of a note that came from such a one: as a pin of the line that
    /// keeps a note is, however many lines lie between. A note is from a
    /// message before the one that keeps it: this ends.
    pub(super) fn rests_on(&self, mut number: usize, kept: &dyn Fn(usize) -> bool) -> bool {
        while !kept(number) {
            let Some(from) = self.notes.source_of(number) else {
                return false;
            };
            number = from;
        }
        true
    }

    /// Whether `note` was kept by a message, or came from one, that
    /// [`rests_on`](Self::rests_on) what `kept` holds of.
    pub(super) fn note_rests_on(&self, note: &Note, kept: &dyn Fn(usize) -> bool) -> bool {
        let mut of = [Some(note.kept), note.from].into_iter().flatten();
        of.any(|number| self.rests_on(number, kept))
    }

    /// Whether the agent `id` is not to be told the message `number`: because
    /// that is kept from it, or is only word of a note that came from one that
    /// is.
    pub(super) fn hides(&self, number: usize, id: &str) -> bool {
        self.rests_on(number, &|number| self.hidden.from(number, id))
    }

    /// Whether the agent `id` is not to be told of `note`: it was kept by a
    /// message, or came from one, that is kept from it.
    pub(super) fn withholds(&self, note: &Note, id: &str) -> bool {
        self.note_rests_on(note, &|number| self.hidden.from(number, id))
    }

    /// The line of `told` as the agent `id` may read it, with the names of its
    /// files or, `unnamed`, without. ⚠ It names a turn by what was asked for
    /// it: a message kept from that agent is named by its number instead.
    pub(super) fn told_to(&self, id: &str, number: usize, told: &Told, unnamed: bool) -> String {
        let line = if unnamed { &told.unnamed } else { &told.line };
        let mut line = line.clone();
        // The announcement of a public correction can name a private
        // predecessor. Only redact the reference Telmoni itself wrote.
        if line.contains(", in the place of note ")
            && let Some(old) =
                self.notes.all().iter().find(|old| {
                    old.since == number && matches!(old.standing, Standing::Replaced(_))
                })
            && self.withholds(old, id)
        {
            line = line.replacen(&format!(", in the place of note {}", old.id), "", 1);
        }
        // One written before a line said which message it quotes may quote any.
        let of = match told.asked {
            Some(number) => [number].into(),
            None => self.hidden.numbers(),
        };
        for number in of {
            let said = number.checked_sub(1).and_then(|at| self.entries.get(at));
            if let Some(Entry::Developer { text, .. }) = said
                && self.hidden.from(number, id)
            {
                let kept = format!("#{number}, which is kept from you");
                line = line.replacen(&quoted(text), &kept, 1);
            }
        }
        line
    }

    /// The number of the last thing said: none before there is one.
    fn last_said(&self) -> Option<usize> {
        let said = |entry: &Entry| !matches!(entry, Entry::Told(told) if !told.late);
        self.entries.iter().rposition(said).map(|at| at + 1)
    }
}

/// What a line that follows `/exclude` or `/include` names: messages, each by
/// its number, and agents. None where a word of it is neither.
fn numbers(rest: &str) -> (Vec<(usize, usize)>, Vec<&str>) {
    let (mut found, mut names) = (Vec::new(), Vec::new());
    let words = rest.split(|c: char| c.is_whitespace() || c == ',');
    for word in words.filter(|word| !word.is_empty()) {
        let bare = |word: &str| word.trim_start_matches('#').parse::<usize>().ok();
        let range = word
            .split_once('-')
            .and_then(|(a, b)| Some((bare(a)?, bare(b)?)));
        match range.or_else(|| bare(word).map(|one| (one, one))) {
            Some(range) => found.push(range),
            None if !["from", "for", "to"].contains(&word) => names.push(word),
            None => {}
        }
    }
    (found, names)
}

/// `numbers`, sorted, as a line names messages by them: `#3, #5 and #6`.
fn listed(numbers: &BTreeSet<usize>) -> String {
    let named = numbers.iter().map(|number| format!("#{number}"));
    listing(&named.collect::<Vec<_>>())
}

/// `all` in a line: `3, 5 and 6`.
fn listing<T: std::fmt::Display>(all: &[T]) -> String {
    let named: Vec<String> = all.iter().map(T::to_string).collect();
    match named.split_last() {
        Some((last, before)) if !before.is_empty() => {
            format!("{} and {last}", before.join(", "))
        }
        _ => named.concat(),
    }
}

impl Chat<'_> {
    /// Shows the chat's last messages by their numbers, all of them, or the
    /// one that `rest` gives the number of.
    pub(super) fn thread(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        self.keeps_all_late(screen)?;
        let all = &self.record.entries;
        if let Some(number) = message(rest) {
            let Some(entry) = number.checked_sub(1).and_then(|at| all.get(at)) else {
                return self.no_message(screen, number);
            };
            let heading = match entry {
                Entry::Told(_) => format!("#{number}:"),
                said => format!("#{number}, {}:", said.who()),
            };
            // ⚠ As it was said: what the chat says of it comes after, apart.
            screen.shown(&heading, entry.text())?;
            let changed = self.changed_by(number);
            if !changed.is_empty() {
                let named: Vec<String> = changed.iter().take(LISTED).map(Changed::told).collect();
                let more = match changed.len().saturating_sub(LISTED) {
                    0 => String::new(),
                    more => format!(", and {more} more"),
                };
                screen.aside(&format!(
                    "(#{number} changed {}: {}{more})",
                    some(changed.len(), "file"),
                    named.join(", ")
                ))?;
            }
            for (note, by, again) in self.record.notes.gone_of(number) {
                screen.aside(&no_longer_stands(note, by, again))?;
            }
            return Ok(());
        }
        if !matches!(rest, "" | "all") {
            return screen.aside(
                "(/thread lists the last messages, /thread all every one, and /thread <number> \
                 shows one whole)",
            );
        }
        if all.is_empty() {
            return screen.aside("(nothing has been said in this chat yet)");
        }
        let from = match rest {
            "all" => 0,
            _ => all.len().saturating_sub(LISTED),
        };
        let mut rows = Vec::new();
        if from > 0 {
            rows.push(plain(&format!(
                "({} before these: /thread all lists every one)",
                some(from, "message")
            )));
        }
        for (at, entry) in all.iter().enumerate().skip(from) {
            let number = at + 1;
            let mut row = format!("#{number} {}: {}", entry.who(), glimpse(entry.text()));
            let marks: Vec<String> = [self.pinned(number), self.kept_from(number)]
                .into_iter()
                .flatten()
                .chain(self.gone_of(number))
                .collect();
            if !marks.is_empty() {
                row.push_str(&format!(" ({})", marks.join("; ")));
            }
            rows.push(plain(&row));
        }
        screen.listed(&rows)
    }

    fn no_message(&self, screen: &mut Screen<'_, '_>, number: usize) -> Result<()> {
        screen.aside(&format!(
            "(no message #{number} here: /thread lists them; nothing was changed)"
        ))
    }

    /// What is said of the message `number` where it is pinned.
    fn pinned(&self, number: usize) -> Option<String> {
        let pin = self.record.notes.pin_of(number);
        pin.filter(|pin| pin.stands()).map(|_| "pinned".to_owned())
    }

    /// What a line says of the message `number` where something it settled no
    /// longer stands, or it said such a thing again.
    fn gone_of(&self, number: usize) -> impl Iterator<Item = String> {
        let gone = self.record.notes.gone_of(number);
        gone.map(|(note, _, again)| match again {
            false => format!("its {} {} no longer stands", note.one(), note.id),
            true => format!(
                "says {} {} again, which no longer stands",
                note.one(),
                note.id
            ),
        })
    }

    /// Whom the message `number` is kept from, by their names.
    fn kept_from(&self, number: usize) -> Option<String> {
        let named: BTreeSet<Option<&str>> = self.record.hidden.named(number).collect();
        // By an id no agent has, whether it is kept from any there is.
        let all = self.record.hidden.from(number, "");
        let mut others: Vec<String> = named
            .into_iter()
            .flatten()
            .filter(|id| self.record.hidden.from(number, id) != all)
            .map(|id| self.title_of(id))
            .collect();
        others.sort();
        match (all, others.is_empty()) {
            (true, true) => Some("kept from every agent".to_owned()),
            (true, false) => Some(format!("kept from every agent but {}", others.join(", "))),
            (false, true) => None,
            (false, false) => Some(format!("kept from {}", others.join(", "))),
        }
    }

    /// Does what `/note` with `rest` asks for.
    pub(super) fn note(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        self.keeps_all_late(screen)?;
        match Asks::read(rest) {
            Asks::List => self.list_notes(screen, false),
            Asks::All => self.list_notes(screen, true),
            Asks::New(About::Pinned, text) => self.pin(screen, text),
            Asks::New(about, text) => {
                let (text, from) = sourced(text);
                self.keep(screen, about, text, from, None)
            }
            Asks::Correct(id, text) => {
                let Some(note) = self.standing_note(screen, id)? else {
                    return Ok(());
                };
                let (about, (text, from)) = (note.about, sourced(text));
                self.keep(screen, about, text, from, Some(id))
            }
            Asks::Mark(id, deed, by) => self.mark(screen, id, deed, by),
            Asks::Unclear => screen.aside(
                "(/note lists what the chat keeps. /note all includes the full history. \
                 /note decision: TEXT keeps one. Other labels include objective, constraint, \
                 rejected, question, todo and done. /note 3: TEXT corrects the \
                 third, /note 3 drop takes it off and /note 3 keep makes it yours. /note 3 done \
                 marks an objective, a question or a to-do. Use /note 3 done (#5) to name the message that did the work.)",
            ),
        }
    }

    /// The note `id`, where it still stands: else why nothing is done is said.
    /// ⚠ With what stands there now, where what took its place was corrected in
    /// turn: named alone, that one would read as the note to correct.
    fn standing_note(&self, screen: &mut Screen<'_, '_>, id: usize) -> Result<Option<&Note>> {
        let notes = &self.record.notes;
        let why = match notes.get(id) {
            Some(note) if note.stands() => return Ok(Some(note)),
            Some(note) => match (note.standing, notes.in_place_of(note)) {
                (Standing::Replaced(by), Some(now)) if now.id != by => format!(
                    "note {by} took the place of note {id}, and note {} stands there now",
                    now.id
                ),
                (Standing::Replaced(by), Some(_)) => {
                    format!("note {by} took the place of note {id}")
                }
                _ => format!("note {id} no longer stands"),
            },
            None => format!("there is no note {id}"),
        };
        screen.aside(&format!("({why}: /note lists them; nothing was changed)"))?;
        Ok(None)
    }

    /// Keeps `text` as what it is `about`, from the message `from` or the last
    /// one, in the place of the note `replaces`. ⚠ Each agent hears of it by
    /// the line this adds to the chat, so nothing of an earlier note is in it:
    /// that may have come from a message kept from one of them.
    fn keep(
        &mut self,
        screen: &mut Screen<'_, '_>,
        about: About,
        text: &str,
        from: Option<usize>,
        replaces: Option<usize>,
    ) -> Result<()> {
        let count = self.record.entries.len();
        if let Some(number) = from.filter(|number| !(1..=count).contains(number)) {
            return self.no_message(screen, number);
        }
        // As it is kept and shown, before anything is asked of it.
        let text = &*printable(text);
        // A message is pinned whole by its number alone, in no other's place.
        let whole = about == About::Pinned && text.is_empty() && from.is_some();
        let whole = whole && replaces.is_none();
        if text.is_empty() && !whole {
            return screen.aside(
                "(nothing to keep there: a note says something, as in /note decision: TEXT)",
            );
        }
        let mut again = String::new();
        let (body, why) = explained(about, text);
        if about == About::Done
            && replaces.is_none()
            && let Said::Stands(todo) | Said::Over(todo) = self.record.notes.said(About::Todo, body)
        {
            return self.mark(screen, todo.id, Deed::Done, from);
        }
        let mut replaces = replaces;
        match self.record.notes.said(about, body) {
            Said::Stands(note)
                if note.new_reason(why) && replaces.is_none_or(|id| id == note.id) =>
            {
                replaces = Some(note.id);
            }
            // What an agent said becomes theirs as they say it too.
            Said::Stands(note) if replaces.is_none() => {
                return match note.by {
                    Some(_) => self.mark(screen, note.id, Deed::Keep, None),
                    None => screen.aside(&format!("(note {} says that already)", note.id)),
                };
            }
            Said::Stands(note) => {
                return screen.aside(&format!(
                    "(note {} says that already; nothing was changed)",
                    note.id
                ));
            }
            // ⚠ What was corrected does not stand again beside what took its
            // place because it is typed once more, nor in the place of another
            // note: it is put back by correcting the one that stands for it.
            Said::Aside(old, Some(now)) if replaces != Some(now.id) => {
                return screen.aside(&format!(
                    "(note {} said that, and note {now} stands in its place: /note {now}: {} \
                     puts it back; nothing was kept)",
                    old.id,
                    printable(text),
                    now = now.id
                ));
            }
            Said::Aside(old, None) => {
                again = format!("; note {} said that, and no longer stands", old.id);
            }
            Said::Aside(..) => {}
            // ⚠ Kept as what it is now, it is no less what was put aside as
            // something else: that is said.
            Said::Over(_) | Said::Never => {
                if let Some(old) = self.record.notes.aside_as_another(about, body) {
                    again = format!("; {} {} said that, and no longer stands", old.one(), old.id);
                }
            }
        }
        // A guessed source is not evidence that the message said this.
        let linked = about == About::Decision && from.is_some();
        let open = |number: &usize| self.kept_from(*number).is_none();
        let from = from.or_else(|| self.record.last_said().filter(open));
        let id = self.record.notes.next();
        let what = match (whole, from) {
            (true, Some(from)) => format!("pinned #{from}, whole"),
            _ => format!("keeps {} {}", article(about.one()), about.one()),
        };
        let mut line = format!("The developer {what} (note {id}");
        if let Some(from) = from.filter(|_| !whole) {
            line.push_str(&format!(", from #{from}"));
        }
        if let Some(replaced) = replaces {
            line.push_str(&format!(", in the place of note {replaced}"));
        }
        line.push(')');
        if !whole {
            line.push_str(&format!(": {}", printable(text)));
        }
        let kept = Kept {
            id,
            about,
            text: body.to_owned(),
            why: why.map(str::to_owned),
            from,
            linked,
            replaces,
        };
        self.tell_all(screen, line.clone(), "note", json!(kept))?;
        let hidden = from.and_then(|number| Some((number, self.kept_from(number)?)));
        let goes = match hidden {
            Some((number, whom)) => format!("it is {whom}, as #{number} is"),
            None => GOES.to_owned(),
        };
        screen.aside(&format!("({}; {goes}{again})", yours(&line)))?;
        self.shared_again(screen)
    }

    /// Marks the note `id` as the person says: as done by the message `by`,
    /// or by the one in which an agent said it was.
    fn mark(
        &mut self,
        screen: &mut Screen<'_, '_>,
        id: usize,
        deed: Deed,
        by: Option<usize>,
    ) -> Result<()> {
        let count = self.record.entries.len();
        if let Some(number) = by.filter(|number| !(1..=count).contains(number)) {
            return self.no_message(screen, number);
        }
        // The report may have closed the task before the developer had a
        // chance to name the turn that actually made the change.
        let relink = deed == Deed::Done && by.is_some();
        let note = match self.record.notes.get(id) {
            Some(note)
                if (relink || deed == Deed::Keep)
                    && matches!(note.standing, Standing::Settled(_)) =>
            {
                note
            }
            _ => {
                let Some(note) = self.standing_note(screen, id)? else {
                    return Ok(());
                };
                note
            }
        };
        let one = note.about.one();
        if deed == Deed::Keep && note.by.is_none() {
            return screen.aside(&format!("(note {id} is yours already)"));
        }
        // Only what is to be reached, done or answered comes to an end so.
        if deed == Deed::Done && !(note.can_finish() || relink && note.about == About::Done) {
            return screen.aside(&format!(
                "(note {id} is {} {one}, which stands until it is taken off: /note {id} drop \
                 does that; nothing was changed)",
                article(one)
            ));
        }
        let message = note.from.filter(|_| note.is_message());
        let by = by.or(note.claimed.as_ref().map(|(number, _)| *number));
        let by = by.filter(|_| deed == Deed::Done);
        let line = match deed {
            // ⚠ What it says stands or not as it did before it was pinned.
            Deed::Drop if let Some(number) = message => {
                format!("The developer unpinned #{number}")
            }
            Deed::Done => format!(
                "The developer marked note {id}, {} {one}, done",
                article(one)
            ),
            Deed::Drop => format!(
                "The developer took note {id}, {} {one}, off: it no longer stands",
                article(one)
            ),
            Deed::Keep => format!("The developer confirmed note {id}, {} {one}", article(one)),
        };
        self.tell_all(screen, line.clone(), "marked", marked(id, deed, by))?;
        screen.aside(&format!("({}; {GOES})", yours(&line)))?;
        self.shared_again(screen)
    }

    /// Adds `line` to the chat, as something each agent is told once, with
    /// what it changes in the notes under `key`.
    pub(super) fn tell_all(
        &mut self,
        screen: &mut Screen<'_, '_>,
        line: String,
        key: &str,
        change: Value,
    ) -> Result<()> {
        let mut row = json!({ "told": line, "unnamed": line });
        row[key] = change;
        let told = Told {
            unnamed: line.clone(),
            line,
            names: BTreeSet::new(),
            asked: None,
            late: false,
            note: true,
        };
        self.record.push(Entry::Told(told), row);
        self.lasts(screen)
    }

    /// Keeps what the agent in `slot` said since its last turn ended, where
    /// it said anything: once, as something each other agent is told. ⚠ An
    /// answer can come once its turn is over, and was drawn: no turn holds
    /// it, and the next agent would not know of it. Whether there was any.
    pub(super) fn keeps_late(&mut self, slot: usize) -> Result<bool> {
        let seat = self.seat_mut(slot)?;
        let said = std::mem::take(&mut seat.said_late).text();
        if said.trim().is_empty() {
            return Ok(false);
        }
        let signed = seat.signed();
        let line = format!(
            "{signed} said this after its turn had ended:\n{}",
            said.trim_end()
        );
        let row = json!({ "told": line, "unnamed": line, "late": seat.id, "signed": signed });
        let entry = Entry::Told(Told {
            unnamed: line.clone(),
            line,
            names: BTreeSet::new(),
            asked: None,
            late: true,
            note: false,
        });
        let (row, _) = self.with_kept(row, &said, &entry);
        // Its own words: it is not told them again.
        let index = self.record.entries.len();
        self.record.push(entry, row);
        self.seat_mut(slot)?.standing.seen.spoke(index);
        Ok(true)
    }

    /// [`Self::keeps_late`] for every agent, before anything is sent to one.
    pub(super) fn keeps_all_late(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        let slots: Vec<usize> = self.seats.iter().map(|seat| seat.slot).collect();
        let mut any = false;
        for slot in slots {
            any |= self.keeps_late(slot)?;
        }
        if any { self.lasts(screen) } else { Ok(()) }
    }

    /// Has what the person was just told is kept outlast the computer: said
    /// where it cannot.
    fn lasts(&mut self, screen: &mut Screen<'_, '_>) -> Result<()> {
        match self.record.synced() {
            Ok(()) => Ok(()),
            Err(why) => screen.aside(&format!(
                "(⚠ that may be lost once this chat ends: {})",
                printable(&format!("{why:#}"))
            )),
        }
    }

    /// Keeps the message `number` from whom the one `of` is kept, the same
    /// sent before; and what is said of that, where it is from any.
    pub(super) fn kept_as(&mut self, number: usize, of: usize) -> Option<String> {
        let whom = self.kept_from(of)?;
        for row in self.record.hidden.as_was(number, of) {
            self.record.keep(&row);
        }
        Some(format!("(#{number} is {whom}, as #{of} is)"))
    }

    /// Says what the chat keeps of the message that was just recorded, and
    /// what it does not, though that says so.
    pub(super) fn tell_kept(&self, screen: &mut Screen<'_, '_>, found: &Found) -> Result<()> {
        let mut said = Vec::new();
        if !found.kept.is_empty() {
            let kept = found.kept.iter();
            let kept: Vec<String> = kept
                .map(|one| match one.replaces {
                    Some(id) => format!("{} {} in the place of {id}", one.about.one(), one.id),
                    None => format!("{} {}", one.about.one(), one.id),
                })
                .collect();
            said.push(format!("kept from this: {}", kept.join(", ")));
        }
        if !found.settled.is_empty() {
            let done: Vec<String> = found.settled.iter().map(usize::to_string).collect();
            said.push(format!("done by this: note {}", done.join(", ")));
        }
        for id in &found.confirmed {
            said.push(format!("note {id} is yours now"));
        }
        if let Some(first) = found.claimed.first() {
            let says = match found.claimed.as_slice() {
                [_] => format!("note {first} is done, which stands"),
                all => format!("notes {} are done, which stand", listing(all)),
            };
            let marks = if found.claimed.len() == 1 {
                "it"
            } else {
                "the first"
            };
            said.push(format!(
                "this says that your {says} until you say so: /note {first} done marks {marks}"
            ));
        }
        for id in &found.again {
            said.push(format!(
                "⚠ this says note {id} again, which no longer stands: that stays so"
            ));
        }
        for (id, text) in &found.proposed {
            said.push(format!(
                "this would change your note {id}, which stands as it is: /note {id}: {} does so",
                printable(text)
            ));
        }
        if said.is_empty() {
            return Ok(());
        }
        screen.aside(&format!("({}; /note lists them)", said.join("; ")))
    }

    /// Lists what the chat keeps: what stands, then what no longer does.
    fn list_notes(&self, screen: &mut Screen<'_, '_>, all: bool) -> Result<()> {
        let notes = &self.record.notes;
        if notes.all().is_empty() {
            return screen.aside(
                "(nothing is kept yet: /note decision: TEXT keeps a decision, and /pin <number> \
                 a message)",
            );
        }
        let mut rows = Vec::new();
        for about in About::ALL {
            let of = notes.all().iter().filter(|note| note.about == about);
            let mut of = of.filter(|note| note.stands()).peekable();
            if of.peek().is_some() {
                rows.push(plain(about.heading()));
            }
            rows.extend(of.map(|note| plain(&format!("  {}", self.note_line(note)))));
        }
        let mut past: Vec<&Note> = notes.all().iter().filter(|note| !note.stands()).collect();
        if !past.is_empty() {
            rows.push(plain("No longer standing"));
            past.sort_by_key(|note| note.since);
            let left = if all {
                0
            } else {
                past.len().saturating_sub(PAST)
            };
            if left > 0 {
                rows.push(plain(&format!(
                    "  ({} before these, see /note all)",
                    some(left, "note")
                )));
            }
            for note in past.split_off(left) {
                let how = match note.standing {
                    Standing::Replaced(by) => format!("note {by} took its place"),
                    Standing::Settled(by) => self.done_by(note, by),
                    Standing::Dropped | Standing::Stands => "taken off".to_owned(),
                };
                rows.push(plain(&format!("  {} [{how}]", self.note_line(note))));
            }
        }
        screen.listed(&rows)
    }

    /// A note in a line, as the person is shown it.
    fn note_line(&self, note: &Note) -> String {
        let text = match (note.is_message(), note.from) {
            (true, Some(from)) => {
                let said = self.record.entries.get(from.saturating_sub(1));
                let said = said.map_or("", Entry::text);
                let gone: Vec<String> = self.gone_of(from).collect();
                let gone = match gone.is_empty() {
                    true => String::new(),
                    false => format!(" ({})", gone.join("; ")),
                };
                return format!("{}. #{from}, whole: {}{gone}", note.id, glimpse(said));
            }
            _ => printable(&note.whole()),
        };
        // All of a long one is in the line that keeps it.
        let text = match both_ends(&text) {
            short if short == text => text,
            short => format!("{short} (whole in /thread {})", note.kept),
        };
        let from = format!(" ({})", self.came_from(note.source()));
        // ⚠ One that was put aside cannot be made theirs: it never stands again.
        let by = match &note.by {
            Some(by) if note.put_aside() => format!(", said by {}", printable(by)),
            Some(by) => format!(
                ", said by {}: /note {} keep makes it yours",
                printable(by),
                note.id
            ),
            None => String::new(),
        };
        let done = self.progress(note, None);
        format!("{}. {text}{from}{by}{done}", note.id)
    }

    /// Pins what `rest` says: a message by its number, else that itself.
    pub(super) fn pin(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        if rest.is_empty() {
            return screen.aside(
                "(/pin <number> has every agent told that message whole, and /pin TEXT an \
                 instruction)",
            );
        }
        let (text, from) = sourced(rest);
        let Some(number) = message(rest).or(from.filter(|_| text.is_empty())) else {
            return self.keep(screen, About::Pinned, text, from, None);
        };
        let notes = &self.record.notes;
        let pin = notes.pin_of(number);
        if pin.is_some_and(Note::stands) {
            return screen.aside(&format!("(#{number} is pinned already)"));
        }
        // ⚠ A pin that was corrected does not come back beside what took its
        // place: that is taken off first.
        if let Some(pin) = pin
            && let Some(now) = notes.in_place_of(pin)
        {
            return screen.aside(&format!(
                "(#{number} was pinned as note {}, and note {now} stands in its place: /note {now} \
                 drop takes that off, and /pin {number} pins the message again; nothing was \
                 pinned)",
                pin.id,
                now = now.id
            ));
        }
        self.keep(screen, About::Pinned, "", Some(number), None)
    }

    /// Takes off the pin that `rest` names: by its message's number, or by its
    /// own among the notes.
    pub(super) fn unpin(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        let Some(number) = message(rest) else {
            return screen.aside(
                "(/unpin <number> takes off the pin of that message, or the pinned instruction \
                 that /note lists under that number: the message's, where it is both)",
            );
        };
        let notes = &self.record.notes;
        let pin = notes.pin_of(number).filter(|pin| pin.stands());
        let noted = notes.get(number).filter(|_| !rest.starts_with('#'));
        let noted = noted.filter(|note| note.stands() && note.about == About::Pinned);
        // ⚠ Never the pin of another message, which has that message's number:
        // /note lists it under this one, so which message's it is is said.
        let elsewhere = noted.filter(|note| note.is_message());
        let elsewhere = elsewhere.and_then(|note| note.from);
        let elsewhere = elsewhere.filter(|from| *from != number);
        let noted = noted.filter(|note| !note.is_message());
        // One number can be two pins: the message's goes, and the other is
        // named, as it stays.
        let stays = match (pin, noted, elsewhere) {
            (Some(_), Some(_), _) => Some(format!(
                "(note {number} is a pinned instruction, and stays: /note {number} drop takes \
                 that off)"
            )),
            (Some(_), None, Some(from)) => Some(format!(
                "(note {number} is the pin of #{from}, and stays: /unpin {from} takes that off)"
            )),
            _ => None,
        };
        let Some(id) = pin.or(noted).map(|note| note.id) else {
            return screen.aside(&match elsewhere {
                Some(from) => format!(
                    "(note {number} is the pin of #{from}: /unpin {from} takes that off; nothing \
                     was changed)"
                ),
                None => format!("(nothing pinned by the number {number}: /note lists what is)"),
            });
        };
        self.mark(screen, id, Deed::Drop, None)?;
        match stays {
            Some(stays) => screen.aside(&stays),
            None => Ok(()),
        }
    }

    /// Keeps the messages that `rest` gives the numbers of from the agents it
    /// names, or from all, where they are to be left `out`; else lets those
    /// have them again.
    pub(super) fn exclude(
        &mut self,
        screen: &mut Screen<'_, '_>,
        rest: &str,
        out: bool,
    ) -> Result<()> {
        let (ranges, names) = numbers(rest);
        if ranges.is_empty() {
            return screen.aside(if out {
                "(/exclude 3 5-7 @<name> keeps those messages from that agent, and without a name \
                 from every one: /thread lists them)"
            } else {
                "(/include 3 @<name> lets that agent have a message again that was excluded, and \
                 without a name every one)"
            });
        }
        let count = self.record.entries.len();
        let wrong = ranges
            .iter()
            .find(|(first, last)| *first == 0 || last > &count || first > last);
        if let Some((first, last)) = wrong {
            return self.no_message(screen, if *last > count { *last } else { *first });
        }
        let numbers: BTreeSet<usize> = ranges.iter().flat_map(|(a, b)| *a..=*b).collect();
        let mut agents = Vec::new();
        for name in names {
            // ⚠ One that is nobody's leaves all of it as it was, which is said.
            match self.resolve(screen, name.trim_start_matches('/'))? {
                Some(target) => agents.push((target.id, target.name)),
                None => return screen.aside("(nothing was changed of what they are told)"),
            }
        }
        let ids = (!agents.is_empty())
            .then(|| -> Vec<&str> { agents.iter().map(|(id, _)| id.as_str()).collect() });
        let key = if out { "hide" } else { "show" };
        let mut row = json!({ "for": ids });
        row[key] = json!(numbers);
        self.record.keep(&row);
        self.lasts(screen)?;

        let whom = match agents.as_slice() {
            [] => "every agent".to_owned(),
            some => some
                .iter()
                .map(|(_, name)| name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        };
        let shown = listed(&numbers);
        if !out {
            screen.aside(&format!(
                "({shown} can go to {whom} again: with your next message, where it was missed)"
            ))?;
            return self.shared_again(screen);
        }
        let is = if numbers.len() == 1 { "is" } else { "are" };
        self.copies_anew(screen)?;
        screen.aside(&format!(
            "({shown} {is} kept from {whom}: out of every hand-over, and out of the copy of the \
             chat an agent can read)"
        ))?;
        let with: Vec<String> = self
            .record
            .notes
            .all()
            .iter()
            .filter(|note| note.stands())
            .filter(|note| {
                let record = &self.record;
                record.note_rests_on(note, &|number| numbers.contains(&number))
            })
            .map(|note| note.id.to_string())
            .collect();
        if !with.is_empty() {
            screen.aside(&format!(
                "(what came from there goes with it: note {})",
                with.join(", ")
            ))?;
        }
        // One that is not here now joins with a new session instead, for as long
        // as it is kept from that.
        let here = |id: &String| self.slot_of(id).is_some();
        let named = |id: &String| agents.is_empty() || agents.iter().any(|(named, _)| named == id);
        let away: Vec<String> = self.record.sessions.knowing(&numbers);
        let away: Vec<String> = away
            .into_iter()
            .filter(|id| !here(id) && named(id))
            .collect();
        for id in away {
            screen.aside(&format!(
                "({} had some of that in the session it had here: it gets a new one, without it)",
                self.title_of(&id)
            ))?;
        }
        // ⚠ What a session was sent, or wrote, is there to stay.
        for seat in self.seats.iter().filter(|seat| named(&seat.id)) {
            let any = |of: &dyn Fn(usize) -> bool| numbers.iter().any(|number| of(number - 1));
            let has = if any(&|at| seat.standing.seen.knows(at)) {
                "already has"
            } else if any(&|at| seat.standing.has(at)) {
                "may have"
            } else {
                continue;
            };
            screen.aside(&format!(
                "(⚠ {} {has} some of that in its session here, which cannot be taken back: it gets \
                 a new one once it is started again)",
                seat.title
            ))?;
        }
        Ok(())
    }
}

/// What is said of a change that agents hear of later.
const GOES: &str = "each agent is told with its next message";

/// `line`, told to agents of the developer, as it is told to them.
fn yours(line: &str) -> String {
    let said = line.strip_prefix("The developer ").unwrap_or(line);
    match said.split_once(' ') {
        Some(("keeps", rest)) => format!("kept {rest}"),
        _ => said.to_owned(),
    }
}

fn article(word: &str) -> &'static str {
    if word.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    }
}

/// How `text` begins, in a line, and how much more there is of it.
fn glimpse(text: &str) -> String {
    let text = lines(text);
    let mut full = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let first = full.next().unwrap_or("(nothing)");
    let shown = cut_to(first, GLIMPSE, "…");
    match full.count() {
        0 => shown,
        more => format!("{shown} (and {})", some(more, "more line")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What was said last of a message and an agent holds, whether it was said
    /// of that one or of all.
    #[test]
    fn a_message_is_kept_from_whom_it_was_last_said_to_be() {
        let mut hidden = Hidden::default();
        hidden.heed(&json!({ "hide": [3, 4], "for": null }));
        hidden.heed(&json!({ "show": [3], "for": ["one"] }));
        let from =
            |hidden: &Hidden, number| [hidden.from(number, "one"), hidden.from(number, "two")];
        assert_eq!(from(&hidden, 2), [false, false]);
        assert_eq!(from(&hidden, 3), [false, true]);
        assert_eq!(from(&hidden, 4), [true, true]);
        hidden.heed(&json!({ "hide": [3], "for": ["one"] }));
        hidden.heed(&json!({ "show": [4], "for": null }));
        assert_eq!(from(&hidden, 3), [true, true]);
        assert_eq!(from(&hidden, 4), [false, false]);
    }

    /// Messages are named by number, one or a range, and anything else is
    /// taken for an agent's name.
    #[test]
    fn messages_are_named_by_number() {
        assert_eq!(
            numbers("3, #5-7 from @codex claude"),
            (vec![(3, 3), (5, 7)], vec!["@codex", "claude"])
        );
        assert_eq!(numbers("@codex"), (vec![], vec!["@codex"]));
        assert_eq!(listed(&[1, 2, 3].into()), "#1, #2 and #3");
        assert_eq!(listed(&[4].into()), "#4");
    }
}
