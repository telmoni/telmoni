//! What an agent asks to be allowed, and the person's answer to it.

use std::path::Path;
use std::time::Instant;

use anyhow::Result;
use serde_json::{Value, json};

use super::changes::quoted;
use super::danger;
use super::questions::{Line, permits};
use super::screen::Screen;
use super::turn::Turn;
use super::{Chat, Event};
use crate::acp::event::{
    Danger, Ending, OptionKind, Permission, PermissionEnded, PermissionOption, Source,
};
use crate::acp::{AgentEvent, Process, text};

const PERMISSION: &str = "session/request_permission";

/// An answer to one version of one request. The chat checks the person's
/// actual words against the choices and warnings it gave that version.
#[derive(Debug)]
pub struct Answer {
    pub source: Source,
    pub id: Value,
    pub revision: u64,
    pub text: String,
}

/// The answer to a permission request nobody will answer.
static CANCELLED: std::sync::LazyLock<Value> =
    std::sync::LazyLock::new(|| json!({ "outcome": { "outcome": "cancelled" } }));

/// An agent's request for permission, as the person is asked about it.
pub(super) struct Ask {
    /// The request as the person is asked, and as whoever is told of events
    /// has it: its call as that is by now, what it can destroy by what is
    /// there, and the answers there are to pick from.
    pub(super) request: Permission,
    /// All the answers its agent offers.
    offers: Vec<PermissionOption>,
    /// Whose it is.
    source: Source,
    /// When it was shown to the person, once it has been.
    pub(super) shown: Option<Instant>,
    /// When the first version of a changed question appeared.
    earlier: Option<Instant>,
    /// Whether what it asks has changed since it was last shown.
    pub(super) changed: bool,
}

impl Ask {
    /// The request `asked` of `source`, as its agent sent it, by what is
    /// there in `cwd`.
    pub(super) fn new(source: Source, asked: Permission, cwd: &Path) -> Self {
        let mut ask = Self {
            offers: asked.options.clone(),
            request: asked,
            source,
            shown: None,
            earlier: None,
            changed: false,
        };
        ask.weigh(cwd);
        ask
    }

    /// Whose it is.
    pub(super) fn source(&self) -> &Source {
        &self.source
    }

    /// Whether it is the request `id` of `source`.
    pub(super) fn is(&self, source: &Source, id: &Value) -> bool {
        self.source.session == source.session && self.request.id == *id
    }

    /// Looks at what is there in `cwd` by now: the files it would replace,
    /// what it can destroy, and so the answers there are to pick from. Whether
    /// any of that is another than it was: whoever was told of it is to be
    /// told again.
    pub(super) fn weigh(&mut self, cwd: &Path) -> bool {
        let call = &self.request.call;
        let replaces = call.replaces(cwd);
        let danger = danger::of(call, cwd);
        let options = offered(&self.offers, danger.is_some());
        let request = &mut self.request;
        let other =
            replaces != request.replaces || danger != request.danger || options != request.options;
        (request.replaces, request.danger, request.options) = (replaces, danger, options);
        other
    }

    /// Takes `now`, what its agent asks by now. ⚠ A question stands for what
    /// it showed: where that is another, it is shown again, and an answer to
    /// what it was is none.
    pub(super) fn hear(&mut self, now: &Permission, cwd: &Path) {
        let held = &self.request;
        let described = now.call.described("", false) != held.call.described("", false);
        self.offers.clone_from(&now.options);
        self.request = Permission {
            options: held.options.clone(),
            danger: held.danger.clone(),
            replaces: held.replaces.clone(),
            ..now.clone()
        };
        let other = self.weigh(cwd) || described;
        if self.shown.is_some() && other {
            self.earlier = self.earlier.or(self.shown.take());
            self.changed = true;
        }
    }

    /// An answer to any version of this question must not become a message.
    pub(super) fn first_shown(&self) -> Option<Instant> {
        self.earlier.or(self.shown)
    }
}

/// Those of `all`, the answers an agent offers, that there are to pick from,
/// for what can destroy work or what is not known to. ⚠ Of what can, none
/// allows it from now on where one allows it once: each is asked about.
fn offered(all: &[PermissionOption], dangerous: bool) -> Vec<PermissionOption> {
    let once = dangerous
        && all
            .iter()
            .any(|option| option.kind == OptionKind::AllowOnce);
    let stays = |option: &&PermissionOption| !once || option.kind != OptionKind::AllowAlways;
    all.iter().filter(stays).cloned().collect()
}

impl Permission {
    /// Address the person's answer to precisely the question they read.
    #[must_use]
    pub fn reply(&self, source: &Source, text: String) -> Event {
        Event::Answer(Answer {
            source: source.clone(),
            id: self.id.clone(),
            revision: self.revision,
            text,
        })
    }

    /// The one answer of `kind`. ⚠ Where there are more of it, a word says
    /// nothing of which.
    fn only(&self, kind: &OptionKind) -> Option<&PermissionOption> {
        let mut of_kind = self.options.iter().filter(|one| one.kind == *kind);
        of_kind.next().filter(|_| of_kind.next().is_none())
    }

    /// The answer that `line` picks, as the chat takes one for whoever gives
    /// it: its number, or `y`, `a` or `n` for the one that allows once, allows
    /// always or rejects. ⚠ What can destroy work is allowed by a `yes` in
    /// full alone, with a number where there are more.
    #[must_use]
    pub fn chosen(&self, line: &str) -> Option<&PermissionOption> {
        let line = line.trim().to_ascii_lowercase();
        let numbered = |number: &str| {
            let number = number.trim().parse::<usize>().ok()?;
            self.options.get(number.checked_sub(1)?)
        };
        match (line.as_str(), self.danger.is_some()) {
            ("yes", true) => self.allowing(),
            ("y", false) | ("yes", false) => self.only(&OptionKind::AllowOnce),
            ("a" | "always", false) => self.only(&OptionKind::AllowAlways),
            ("n" | "no", _) => self.only(&OptionKind::RejectOnce),
            (number, false) => numbered(number),
            (line, true) => match line.strip_prefix("yes ") {
                Some(number) => numbered(number),
                None => numbered(line).filter(|option| option.kind.refuses()),
            },
        }
    }

    /// A line that picks the answer of `number`, for one who has the answers
    /// by their numbers: none where there is no such answer.
    #[must_use]
    pub fn answer(&self, number: usize) -> Option<String> {
        let option = self.options.get(number.checked_sub(1)?)?;
        let plain = self.danger.is_none() || option.kind.refuses();
        Some(if plain {
            number.to_string()
        } else {
            format!("yes {number}")
        })
    }

    /// The one answer that allows it: from now on, where there is no other.
    fn allowing(&self) -> Option<&PermissionOption> {
        let once = self.only(&OptionKind::AllowOnce);
        once.or_else(|| self.only(&OptionKind::AllowAlways))
    }

    /// What allows it, where it can destroy work.
    fn takes(&self) -> &'static str {
        match self.allowing() {
            Some(_) => "only yes, in full, allows it",
            None => "only yes with its number, as in yes 1, allows it",
        }
    }

    /// What is said below a question of the agent called `by` about what can
    /// destroy work: where, and how it is allowed.
    pub(super) fn warns(&self, by: &str) -> Option<String> {
        let Danger { can, folder } = self.danger.as_ref()?;
        let how = self.takes();
        let long = match self.allowing().map(|option| &option.kind) {
            Some(OptionKind::AllowOnce) => ", and only this once",
            Some(_) => ", and then from now on",
            None => "",
        };
        Some(format!(
            "(⚠ this can {can}. {by} would do it in {folder}: {how}{long})"
        ))
    }

    /// What is said to who gives it no answer it can take.
    fn unanswered(&self) -> String {
        match &self.danger {
            Some(Danger { can, .. }) => format!(
                "(nothing was answered: this can {can}, and {}; no refuses it)",
                self.takes()
            ),
            None => "(answer with one of the numbers)".to_owned(),
        }
    }
}

impl Chat<'_> {
    pub(super) fn report_ask(&mut self, ask: &mut Ask) {
        self.revision += 1;
        ask.request.revision = self.revision;
        self.report(
            ask.source(),
            &AgentEvent::PermissionRequest(ask.request.clone()),
        );
    }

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
        let reviewing = self.seat(slot).is_ok_and(|seat| self.reviews(&seat.id));
        let Ok(seat) = self.seat_mut(slot) else {
            return Ok(());
        };
        let its = seat.session.is_of(params) && method == PERMISSION;
        let turn = turn.filter(|turn| turn.slot == slot && !turn.cancelling && its);
        let Some(turn) = turn else {
            turn_down(&mut seat.agent, &id, method);
            return Ok(());
        };
        // RPC responses carry just the request id. Two open requests with
        // that id on one connection cannot safely be told apart.
        if let Some(at) = turn.asks.iter().position(|ask| ask.request.id == id)
            && let Some(first) = turn.asks.remove(at)
        {
            self.gone = first.first_shown().or(self.gone);
            self.end_ask(turn, first, Ending::Cancelled)?;
            turn_down(self.agent(slot)?, &id, method);
            if at == 0 {
                screen.settle()?;
            }
            return screen.aside("(two open requests shared an id, so both were refused)");
        }
        let asked = seat.session.asked(id, params);
        let request = asked.request;
        let source = self.source(slot, asked.session, asked.turn)?;
        self.reports(slot, asked.before)?;
        turn.goes_on(&source, &request.call);
        if nobody || reviewing {
            if reviewing {
                screen.note("(permission request declined during review)")?;
            }
            self.decided(turn, &source, &request, Some(true))?;
            turn_down(self.agent(slot)?, &request.id, method);
            return self.ahead(screen);
        }
        // ⚠ Only one that names its session is a word that its agent has
        // that: what names none is taken for this one's, and may be anything.
        turn.begun |= text(params, "sessionId").is_some();
        // ⚠ Where one that is done had its id, this is of another.
        turn.called(&source, &request.call, true);
        screen.asks_about(&source, &request.call)?;
        if request.options.is_empty() {
            // Nothing the person could pick.
            self.decided(turn, &source, &request, Some(true))?;
            turn_down(self.agent(slot)?, &request.id, method);
            return screen.note("(the agent asked permission and offered no answer: refused)");
        }
        // ⚠ Told as the person will be asked: what it can destroy, and the
        // answers that leaves, are the same to whoever shows it.
        let mut ask = Ask::new(source, request, self.place.cwd);
        self.report_ask(&mut ask);
        turn.asks.push_back(ask);
        Ok(())
    }

    /// Takes `line` as the answer to the request shown, or says why it is
    /// none. ⚠ Never to one not yet shown: the chat shows the next that waits.
    pub(super) fn answer_ask(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: &mut Turn,
        line: &str,
    ) -> Result<()> {
        self.choose(screen, turn, 0, line)
    }

    pub(super) fn answer_by_id(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: &mut Turn,
        answer: Answer,
    ) -> Result<()> {
        let matches = |ask: &Ask| {
            ask.source == answer.source
                && ask.request.id == answer.id
                && ask.request.revision == answer.revision
        };
        let Some(at) = turn.asks.iter().position(matches) else {
            return screen.aside("(answer ignored: that question changed or ended)");
        };
        self.choose(screen, turn, at, &answer.text)
    }

    fn choose(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: &mut Turn,
        at: usize,
        line: &str,
    ) -> Result<()> {
        let Some(ask) = turn.asks.get_mut(at) else {
            return Ok(());
        };
        // Another request may have been answered in the meantime, changing
        // what this one would overwrite. Show the revised question first.
        if ask.weigh(self.place.cwd) {
            ask.earlier = ask.earlier.or(ask.shown.take());
            ask.changed = true;
            self.report_ask(ask);
            return screen.aside("(please read the question again because the files have changed)");
        }
        let Some(option) = ask.request.chosen(line).cloned() else {
            return screen.aside(&ask.request.unanswered());
        };
        if ask.offers.iter().filter(|one| one.id == option.id).count() != 1 {
            return screen.aside("(the agent gave more than one answer the same id)");
        }
        if let Some(ask) = turn.asks.remove(at) {
            self.end_ask(turn, ask, Ending::Answered(option))?;
        }
        if at == 0 {
            screen.settle()?;
        }
        Ok(())
    }

    /// Answers all that `turn` asks as nobody will: it was stopped or has
    /// ended, or the input has.
    pub(super) fn refuse_all(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: &mut Turn,
    ) -> Result<()> {
        for ask in std::mem::take(&mut turn.asks) {
            self.end_ask(turn, ask, Ending::Cancelled)?;
        }
        screen.settle()
    }

    /// Tells its agent, and whoever is told of events, `how` the request `ask`
    /// ended. ⚠ Only a no refuses what it asked for, as does that nobody is
    /// left to answer. An answer of a kind this program does not know is
    /// neither, and what its agent took back may have been allowed elsewhere:
    /// what becomes of the call is then for that to say.
    fn end_ask(&mut self, turn: &mut Turn, ask: Ask, how: Ending) -> Result<()> {
        let Ask {
            request, source, ..
        } = ask;
        let (answer, refuses) = match &how {
            Ending::Answered(option) => {
                let outcome = json!({ "outcome": "selected", "optionId": option.id });
                (json!({ "outcome": outcome }), Some(option.kind.refuses()))
            }
            Ending::Withdrawn => (CANCELLED.clone(), None),
            Ending::Cancelled => (CANCELLED.clone(), Some(true)),
        };
        self.agent(turn.slot)?.respond(&request.id, answer);
        let ended = PermissionEnded {
            id: request.id.clone(),
            how,
        };
        self.report(&source, &AgentEvent::PermissionEnded(ended));
        self.decided(turn, &source, &request, refuses)
    }

    /// `request`, of `source`, has ended, which `refuses` it or not where that
    /// was an answer: what a call that is not to be made said it changes is no
    /// change.
    fn decided(
        &mut self,
        turn: &mut Turn,
        source: &Source,
        request: &Permission,
        refuses: Option<bool>,
    ) -> Result<()> {
        let session = &mut self.seat_mut(turn.slot)?.session;
        let Some(told) = session.answered(&source.session, &request.id, refuses) else {
            return Ok(());
        };
        turn.unmade(&source.session, &request.call.id);
        self.reports(turn.slot, told)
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
        let at = turn.asks.iter().position(|ask| ask.request.id == *id);
        let Some(ask) = at.and_then(|at| turn.asks.remove(at)) else {
            return Ok(());
        };
        let (shown, since) = (ask.shown.is_some(), ask.first_shown());
        self.end_ask(turn, ask, Ending::Withdrawn)?;
        if shown {
            let title = self.seat(slot)?.title.clone();
            screen.settle()?;
            screen.aside(&format!("({title} took that question back)"))?;
            // An answer typed to it by now is no message.
            self.gone = since.or(self.gone);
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
        // ⚠ It may have waited behind another: what is there by now says what
        // it can destroy, and whoever was told of it is told what it is now
        // before anyone can answer it.
        if next.weigh(self.place.cwd) {
            self.report_ask(next);
        }
        // The screen only draws it: that it is shown, and its change told,
        // is marked here.
        let by = &self.seat(turn.slot)?.title;
        next.shown = Some(screen.ask(&next.request, next.changed, by)?);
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
    use std::sync::Arc;

    use super::*;

    /// A request that offers what `params` do, for what can destroy work or
    /// what is not known to: as the person is asked.
    fn asked(params: &Value, dangerous: bool) -> Permission {
        let all = PermissionOption::offered(params);
        Permission {
            id: json!(7),
            revision: 1,
            call: Arc::default(),
            by: None,
            title: None,
            description: None,
            options: offered(&all, dangerous),
            danger: dangerous.then(|| Danger {
                can: "delete files",
                folder: "/work".to_owned(),
            }),
            replaces: Vec::new(),
        }
    }

    /// A permission request is answered by number or by letter, and by
    /// nothing else.
    #[test]
    fn a_permission_answer_picks_an_option() {
        let params = json!({ "options": [
            { "optionId": "once", "name": "Allow", "kind": "allow_once" },
            { "optionId": "always", "name": "Always", "kind": "allow_always" },
            { "optionId": "no", "name": "Reject", "kind": "reject_once" },
        ]});
        let ask = asked(&params, false);
        let chosen = |line| ask.chosen(line).map(|option| option.id.as_str());
        assert_eq!(chosen(" 2 "), Some("always"));
        assert_eq!(chosen("Y"), Some("once"));
        assert_eq!(chosen("a"), Some("always"));
        assert_eq!(chosen("no"), Some("no"));
        for other in ["", "0", "4", "maybe", "-1"] {
            assert_eq!(chosen(other), None, "{other}");
        }
    }

    /// What can destroy work is allowed by a yes in full, and by no key pressed
    /// out of habit; never from now on, where it can be allowed once.
    #[test]
    fn what_can_destroy_work_takes_a_yes_in_full() {
        let option = |kind: &str| json!({ "optionId": kind, "name": kind, "kind": kind });
        let ask = |kinds: &[&str]| {
            let options: Vec<Value> = kinds.iter().map(|kind| option(kind)).collect();
            asked(&json!({ "options": options }), true)
        };
        let picks = |ask: &Permission, line: &str| ask.chosen(line).map(|option| option.id.clone());
        let usual = ask(&["allow_always", "allow_once", "reject_once", "reject_always"]);
        // The one that allows it from now on is none of its answers.
        let ids: Vec<&str> = usual.options.iter().map(|one| one.id.as_str()).collect();
        assert_eq!(ids, ["allow_once", "reject_once", "reject_always"]);
        for (line, picked) in [
            ("yes", Some("allow_once")),
            (" YES ", Some("allow_once")),
            ("yes 1", Some("allow_once")),
            ("no", Some("reject_once")),
            ("n", Some("reject_once")),
            ("2", Some("reject_once")),
            ("3", Some("reject_always")),
            ("y", None),
            ("1", None),
            ("a", None),
            ("always", None),
            ("yes 4", None),
            ("yes yes", None),
        ] {
            assert_eq!(picks(&usual, line).as_deref(), picked, "{line}");
        }
        assert_eq!(
            usual.warns("Fake").unwrap(),
            "(⚠ this can delete files. Fake would do it in /work: only yes, in full, allows it, \
             and only this once)"
        );
        // Its agent offers no less than from now on: that is said.
        let always = ask(&["allow_always", "reject_once"]);
        assert_eq!(picks(&always, "yes").as_deref(), Some("allow_always"));
        assert!(always.warns("Fake").unwrap().contains("then from now on"));
        // Which of two it is only their numbers say; so it is of a kind that
        // this program does not know, which a yes is never taken for.
        for several in [
            ask(&["allow_once", "allow_once", "reject_once"]),
            ask(&["allow_for_an_hour", "reject_once"]),
        ] {
            assert_eq!(picks(&several, "yes"), None);
            assert_eq!(picks(&several, "1"), None);
            assert!(picks(&several, "yes 1").is_some());
            assert!(several.warns("Fake").unwrap().contains("as in yes 1"));
            // Whoever answers it by another word is told the same.
            assert_eq!(
                several.unanswered(),
                "(nothing was answered: this can delete files, and only yes with its number, as in \
                 yes 1, allows it; no refuses it)"
            );
        }
        assert_eq!(
            usual.unanswered(),
            "(nothing was answered: this can delete files, and only yes, in full, allows it; no \
             refuses it)"
        );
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
        let ask = asked(&params, false);
        let chosen = |line| ask.chosen(line).map(|option| option.id.as_str());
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

    /// Each answer there is to pick from has a line that picks it, by its
    /// number: one who shows them by number can give any of them, and what
    /// can destroy work is still allowed by nothing short of a yes.
    #[test]
    fn each_answer_has_a_line_that_picks_it() {
        let option = |kind: &str| json!({ "optionId": kind, "name": kind, "kind": kind });
        let kinds = [
            "allow_always",
            "allow_once",
            "reject_once",
            "_defer",
            "reject_always",
        ];
        let options: Vec<Value> = kinds.iter().map(|kind| option(kind)).collect();
        for dangerous in [false, true] {
            let ask = asked(&json!({ "options": options }), dangerous);
            for (number, option) in (1..).zip(&ask.options) {
                let line = ask.answer(number).unwrap();
                assert_eq!(ask.chosen(&line), Some(option), "{line}");
                let allows = !option.kind.refuses();
                assert_eq!(line.starts_with("yes "), dangerous && allows, "{line}");
            }
            assert_eq!(ask.answer(0), None);
            assert_eq!(ask.answer(ask.options.len() + 1), None);
        }
    }
}
