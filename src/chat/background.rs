//! What agents have going on beside their turns. It can still change files, so
//! nothing else is at work here until it is over: neither another agent of this
//! chat nor, by the folder this chat then holds, one of another chat.
//!
//! ⚠ Not every agent can say what goes on. On Linux the commands it ran, and
//! what those left behind, are looked for among all that still runs below it:
//! elsewhere only its word counts.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;

use super::folder::{MESSAGE, Wait};
use super::names::{Command, command};
use super::output::Output;
use super::seats::Seat;
use super::{Chat, Event};
use crate::acp::Goes;
use crate::danger::shell::started;
use crate::keeper::Below;
use crate::text::on_one_line;

/// How often what goes on is looked at again.
const LOOK: Duration = Duration::from_millis(250);

/// How often, and how far apart, a command that still runs as its turn ends is
/// looked at again before it is said to go on: it may be about to end.
const ENDING: (u32, Duration) = (3, Duration::from_millis(100));

/// How many of the commands an agent ran are looked for.
const RAN: usize = 200;

/// A command that an agent ran, read once: what still runs is looked at often,
/// and an agent can have run a long one.
struct Ran {
    command: String,
    /// Its words, whatever a shell takes for itself among them.
    words: Vec<String>,
    /// What it starts, each as its words.
    starts: Vec<Vec<String>>,
}

/// What an agent ran, and what of it the person lets be.
#[derive(Default)]
pub(super) struct Beside {
    /// The folder it works in.
    folder: PathBuf,
    /// The commands it ran, the last of them last, each once.
    ran: Vec<Ran>,
    /// What the person has said may go on beside messages, by its name, and
    /// what of that beside a review too.
    kept: Vec<String>,
    kept_in_review: Vec<String>,
    /// What it was last said to have going, each by its name.
    said: Vec<String>,
}

impl Beside {
    /// That of an agent which has yet to run anything in `folder`.
    pub(super) fn at(folder: &Path) -> Self {
        let whole = folder.canonicalize();
        Self {
            folder: whole.unwrap_or_else(|_| folder.to_owned()),
            ..Self::default()
        }
    }

    /// It was said to have `named` going, as its turn ended or since.
    pub(super) fn said(&mut self, named: &[String]) {
        self.said = named.to_vec();
    }

    /// Of what the person let be, only what is among `going` still is: once
    /// it is over, the next of its name is new.
    pub(super) fn lets_be_only(&mut self, going: &[String]) {
        self.kept.retain(|name| going.contains(name));
        self.kept_in_review.retain(|name| going.contains(name));
    }

    /// Keeps that its agent ran `command`.
    pub(super) fn ran(&mut self, command: String) {
        self.ran.retain(|one| one.command != command);
        self.ran.push(Ran::new(command));
        if self.ran.len() > RAN {
            self.ran.remove(0);
        }
    }
}

impl Seat {
    /// What goes on beside its turns, each by its name as that is shown: what
    /// its agent says does, and the commands it ran that still run, or left
    /// something running here. ⚠ What a script started goes on once that is
    /// over, and no command says it; what the agent has for itself is still its
    /// own, and a program that serves all of the computer works elsewhere.
    pub(super) fn goes_on(&self) -> Vec<String> {
        let mut all = named(&self.session.background());
        if !self.beside.ran.is_empty() {
            let left = |one: &Below| {
                let here = |at: PathBuf| at.starts_with(&self.beside.folder);
                self.agent.is_left(one) && one.folder().is_some_and(here)
            };
            let still = still_run(&self.beside.ran, &self.agent.below(), left);
            for name in still.iter().map(|command| quoted(command)) {
                if !all.contains(&name) {
                    all.push(name);
                }
            }
        }
        all
    }

    /// [`Self::goes_on`] as its turn ends.
    pub(super) fn leaves_going(&self) -> Vec<String> {
        let says = named(&self.session.background());
        let (times, apart) = ENDING;
        for _ in 0..times {
            let all = self.goes_on();
            if all == says {
                return all;
            }
            std::thread::sleep(apart);
        }
        self.goes_on()
    }

    /// What of [`Self::goes_on`] keeps others waiting, or a `review`: all that
    /// the person has not said may go on beside that, where it can change files.
    pub(super) fn keeps_waiting(&self, review: bool) -> Vec<String> {
        let mut all = self.goes_on();
        let kept = match review {
            true => &self.beside.kept_in_review,
            false => &self.beside.kept,
        };
        all.retain(|name| !kept.contains(name));
        all
    }
}

/// `goes`, each by its name as that is shown, once.
fn named(goes: &[Goes]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for one in goes {
        let name = match one {
            Goes::Call(_, call) => quoted(&call.command().unwrap_or_else(|| call.title.clone())),
            Goes::Agent(title) if title.is_empty() => quoted("an agent it started"),
            Goes::Agent(title) => quoted(title),
            Goes::Unknown => quoted(""),
            Goes::Itself => ITSELF.to_owned(),
        };
        if !all.contains(&name) {
            all.push(name);
        }
    }
    all
}

/// What an agent's own work is called that it began with no message sent.
pub(super) const ITSELF: &str = "work it began between your messages";

/// `name` as it is shown. ⚠ An agent's words: whole, and never as this
/// program's own.
fn quoted(name: &str) -> String {
    match on_one_line(name.trim()).as_str() {
        "" => "something it does not name".to_owned(),
        name => format!("\"{name}\""),
    }
}

/// Which of the commands `ran` still run, by what `runs` below their agent, and
/// what one that is over `left` running, by what that was started as.
fn still_run(ran: &[Ran], runs: &[Below], left: impl Fn(&Below) -> bool) -> Vec<String> {
    let is = |one: &Below| {
        let said: Vec<Vec<String>> = one.args.iter().map(|arg| words(arg)).collect();
        let whole = said.concat();
        let its = ran.iter().rev().find(|ran| ran.is(one, &said, &whole));
        let name = its.map(|ran| ran.command.clone());
        let name = name.or_else(|| left(one).then(|| one.args.join(" ")));
        Some((one.id, name?))
    };
    let found: Vec<(u32, String)> = runs.iter().filter_map(is).collect();
    let above = |id: u32| runs.iter().find(|one| one.id == id).map(|one| one.parent);
    let mut still = Vec::new();
    for (id, command) in &found {
        // What a command started is part of it, whatever it is called.
        let mut parents = std::iter::successors(above(*id), |&id| above(id));
        let part = parents.any(|parent| found.iter().any(|(one, _)| *one == parent));
        if !part && !still.contains(command) {
            still.push(command.clone());
        }
    }
    still
}

impl Ran {
    fn new(command: String) -> Self {
        Self {
            words: words(&command),
            starts: started(&command),
            command,
        }
    }

    /// Whether the process `one` is of it: a shell that was given it, or one of
    /// the programs it starts. What it was started as is `said`, each of its
    /// words as those in it, and `whole`.
    fn is(&self, one: &Below, said: &[Vec<String>], whole: &[String]) -> bool {
        let mut starts = self.starts.iter();
        if starts.any(|words| is_started_as(words, &one.args)) {
            return true;
        }
        let words = &self.words;
        if words.len() > 1 {
            let holds =
                |all: &[String], some: &[String]| all.windows(some.len()).any(|at| at == some);
            return holds(whole, words) || whole.len() > 1 && holds(words, whole);
        }
        // ⚠ A single word is found in much that has nothing to do with it.
        !words.is_empty() && (whole == words || said.last() == Some(words) && said.len() > 2)
    }
}

/// Whether a program that a line starts by `words` runs as `args`: itself, or as
/// what another reads, which is how a script runs.
fn is_started_as(words: &[String], args: &[String]) -> bool {
    let Some((program, rest)) = words.split_first() else {
        return false;
    };
    let is = |at: usize| {
        Path::new(&args[at]).file_name() == Path::new(program).file_name()
            && same(rest, &args[at + 1..])
    };
    // ⚠ A bare name that another program is given may be of anything.
    let named = program.contains('/') || !rest.is_empty();
    let last = if named { args.len() } else { args.len().min(1) };
    (0..last).any(is)
}

/// Whether a program given the words `written` in a line has got `args`: what a
/// shell puts in the place of one that holds its signs is not known.
fn same(written: &[String], args: &[String]) -> bool {
    let known = |word: &&String| !word.contains(['$', '*', '?', '~', '{', '[', '`']);
    if written.iter().all(|word| known(&word)) {
        return written == args;
    }
    let mut args = args.iter();
    written
        .iter()
        .filter(known)
        .all(|word| args.any(|arg| arg == word))
}

/// The words of `text`, without what a shell takes for itself around them.
fn words(text: &str) -> Vec<String> {
    let taken =
        |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '\\' | ';' | '&' | '(' | ')');
    let words = text.split(taken).filter(|word| !word.is_empty());
    words.map(str::to_owned).collect()
}

/// What the person can say of work that others wait for.
#[derive(Clone, Copy)]
enum Says {
    Stop,
    Keep,
}

impl Chat<'_> {
    /// The agent in `slot`, which is in no turn, has told something: what it
    /// was not said to have going beside its turns by now is said, the end of
    /// each call among it is drawn when that comes, and so is the end of what
    /// it began by itself. Only where it has `told` of what goes on is
    /// anything but its own work said to have come to: a list it sent
    /// earlier can name for a moment what is just over. ⚠ An agent
    /// can begin something by itself, and one it started can rest with a
    /// command still running: no turn ends by either, and no message has
    /// asked for the folder, which the chat is to have for it all the same.
    pub(super) fn comes_to_go_on(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: usize,
        told: bool,
    ) -> Result<()> {
        let seat = self.seat_mut(slot)?;
        let goes_on = seat.session.background();
        let mut named = named(&goes_on);
        let its_own = |all: &[String]| all.iter().any(|name| name == ITSELF);
        let own_over = its_own(&seat.beside.said) && !its_own(&named);
        if !told {
            let said = &seat.beside.said;
            named.retain(|name| name == ITSELF || said.contains(name));
        }
        let news = named.iter().any(|name| !seat.beside.said.contains(name));
        // Of what is over nothing is let be: the next of that name is new.
        if !seat.beside.kept.is_empty() {
            let all = seat.goes_on();
            seat.beside.lets_be_only(&all);
        }
        seat.beside.said(&named);
        let (agent, title) = (Arc::from(seat.id.as_str()), seat.title.clone());
        if !named.is_empty() {
            self.folder.wants();
        }
        screen.watches(&agent, &goes_on, &title)?;
        if own_over {
            screen.beside_turn(&format!(
                "({title} finished the work it began between your messages)"
            ))?;
        }
        if news {
            screen.beside_turn(&format!("({})", still_has(&title, &named)))?;
        }
        Ok(())
    }

    /// Waits until no other agent has work going beside its turns. False if
    /// the person stopped waiting or the agent stopped. ⚠ What they let be
    /// before is waited for again where the one in `slot` is to review: what it
    /// finds is of files that nothing should change meanwhile.
    pub(super) fn alone(
        &mut self,
        screen: &mut Output<'_, '_>,
        slot: Option<usize>,
        wait: &Wait,
    ) -> Result<bool> {
        let mut said = Vec::new();
        loop {
            match slot {
                Some(slot) if !self.hear_out(screen, slot)? => return Ok(false),
                Some(_) => {}
                None => self.hear_deferred(screen, true)?,
            }
            let its = slot.and_then(|slot| self.seat(slot).ok());
            let review = its.is_some_and(|seat| self.reviews(&seat.id));
            let others = self.seats.iter().filter(|seat| Some(seat.slot) != slot);
            let going = others.map(|seat| (seat.title.clone(), seat.keeps_waiting(review)));
            let going: Vec<_> = going.filter(|(_, all)| !all.is_empty()).collect();
            if going.is_empty() {
                if !said.is_empty() {
                    screen.aside(OVER)?;
                }
                return Ok(true);
            }
            if going != said {
                let each = going.iter().map(|(title, all)| still_has(title, all));
                let each = each.collect::<Vec<_>>().join("; ");
                screen.aside(&format!(
                    "({each}. That can change files: {} until it is over. /stop ends it, /keep \
                     lets it go on, Ctrl-C stops waiting)",
                    wait.waits()
                ))?;
                said = going;
            }
            match self.says_of_it() {
                Some(Says::Stop) => self.stop_beside(screen, slot)?,
                Some(Says::Keep) => {
                    self.keep_beside(screen, slot, review)?;
                    // It is not over: that is not said of it.
                    said.clear();
                }
                None if self.waits(screen, LOOK, wait)? => {}
                None => return Ok(false),
            }
        }
    }

    /// A provider mode change cannot cover work started before the change.
    pub(super) fn may_end_its(&mut self, screen: &mut Output<'_, '_>, slot: usize) -> Result<bool> {
        let wait = &MESSAGE;
        let mut said = Vec::new();
        loop {
            self.hear_deferred(screen, true)?;
            let Ok(seat) = self.seat(slot) else {
                return Ok(true);
            };
            let going = seat.goes_on();
            if going.is_empty() {
                if !said.is_empty() {
                    screen.aside(OVER)?;
                }
                return Ok(true);
            }
            if going != said {
                screen.aside(&format!(
                    "({}. Earlier work must finish before a review: {} until it is over. /stop \
                     ends it now, Ctrl-C stops waiting)",
                    still_has(&seat.title, &going),
                    wait.waits()
                ))?;
                said = going;
            }
            match self.says_of_it() {
                Some(Says::Stop) => {
                    self.restart(screen, slot)?;
                    return Ok(true);
                }
                Some(Says::Keep) => {
                    screen.aside("(it cannot go on: it started before review mode)")?;
                }
                None if self.waits(screen, LOOK, wait)? => {}
                None => return Ok(false),
            }
        }
    }

    /// What the person has said of what others wait for, where they have: as
    /// they type it, or as the next line of a pipe's.
    fn says_of_it(&mut self) -> Option<Says> {
        let says = |line: &str| match command(line)? {
            (Command::Stop, "") => Some(Says::Stop),
            (Command::Keep, "") => Some(Says::Keep),
            _ => None,
        };
        let typed = self
            .deferred
            .iter()
            .position(|event| matches!(event, Event::Typed(line, _) if says(line).is_some()));
        if let Some(Event::Typed(line, _)) = typed.and_then(|at| self.deferred.remove(at)) {
            return says(&line);
        }
        if let Some(line) = self.held.front() {
            let said = says(&line.text).filter(|_| line.at.is_none())?;
            self.held.pop_front();
            return Some(said);
        }
        let next = |event: &Event| matches!(event, Event::Line(_) | Event::Typed(..));
        let at = self.deferred.iter().position(next)?;
        let Event::Line(line) = &self.deferred[at] else {
            return None;
        };
        let said = says(line)?;
        self.deferred.remove(at);
        Some(said)
    }

    /// Ends what agents have going on beside their turns, but for the one in
    /// `but`: each is ended with all it started, and started once more.
    pub(super) fn stop_beside(
        &mut self,
        screen: &mut Output<'_, '_>,
        but: Option<usize>,
    ) -> Result<()> {
        let others = self.seats.iter().filter(|seat| Some(seat.slot) != but);
        let going = others.filter(|seat| !seat.goes_on().is_empty());
        let going: Vec<(usize, String)> =
            going.map(|seat| (seat.slot, seat.title.clone())).collect();
        if going.is_empty() {
            return screen.aside(NOTHING);
        }
        for (slot, title) in going {
            screen.aside(&format!(
                "(ending {title} with what it has going, and starting it again)"
            ))?;
            self.restart(screen, slot)?;
        }
        Ok(())
    }

    /// Lets what agents have going on beside their turns, but for the one in
    /// `but`, go on beside messages, and beside a `review` where one waited for
    /// it: that is not waited for from here on.
    pub(super) fn keep_beside(
        &mut self,
        screen: &mut Output<'_, '_>,
        but: Option<usize>,
        review: bool,
    ) -> Result<()> {
        let mut kept = Vec::new();
        for seat in &mut self.seats {
            let going = seat.goes_on();
            // Of what is over nothing is kept: the next of that name is new.
            seat.beside.lets_be_only(&going);
            if Some(seat.slot) != but {
                kept.extend(going.iter().cloned());
                if review {
                    seat.beside.kept_in_review.clone_from(&going);
                }
                seat.beside.kept = going;
            }
        }
        if kept.is_empty() {
            return screen.aside(NOTHING);
        }
        let waits = if review {
            "nothing"
        } else {
            "nothing but a review"
        };
        screen.aside(&format!(
            "({} may go on: {waits} waits for it. What it changes is told as changed outside a \
             turn, or in ways the agent then at work did not report)",
            kept.join(", ")
        ))
    }
}

/// What the agent called `title` has going by `all` their names.
pub(super) fn still_has(title: &str, all: &[String]) -> String {
    let all = all.join(", ");
    format!("{title} still has this going in the background: {all}")
}

/// What is said once what was waited for is over.
const OVER: &str = "(nothing goes on in the background now: going on)";

/// What a person is told who would end or keep what is not there.
const NOTHING: &str = "(nothing goes on in the background here)";

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(all: &[(u32, u32, &[&str])]) -> Vec<Below> {
        let one = |(id, parent, args): &(u32, u32, &[&str])| Below {
            id: *id,
            parent: *parent,
            args: args.iter().map(|&arg| arg.to_owned()).collect(),
        };
        all.iter().map(one).collect()
    }

    /// A command is found by the shell it was given to, or by a program it
    /// names; the agent, its helpers and what a command started are not it.
    #[test]
    fn a_command_that_still_runs_is_found() {
        let agent = &["node", "/usr/lib/agent/index.js", "acp"][..];
        let still = |command: &str, args: &[&str]| {
            let runs = runs(&[
                (10, 1, agent),
                (11, 10, args),
                (12, 11, &["node", "vite.js"]),
            ]);
            still_run(&[Ran::new(command.to_owned())], &runs, |_| false).len()
        };
        for (command, args) in [
            ("npm run dev", &["/bin/bash", "-c", "npm run dev"][..]),
            ("npm run dev &", &["npm run dev"]),
            (
                "npm run dev",
                &[
                    "/bin/bash",
                    "-c",
                    "source /tmp/x && eval 'npm run dev' < /dev/null",
                ],
            ),
            (
                "cd web && nohup python3 serve.py --port 80 >log 2>&1 &",
                &["python3", "serve.py", "--port", "80"],
            ),
            (
                "(sleep 100; touch x) &",
                &["bash", "-c", "(sleep 100; touch x) &"],
            ),
            ("make", &["make"]),
            ("make", &["/bin/sh", "-c", "make"]),
            // A script is what another program reads.
            ("./watch.sh &", &["/bin/sh", "./watch.sh"]),
            (
                "nohup ./watch.sh >/dev/null 2>&1 &",
                &["/bin/sh", "./watch.sh"],
            ),
            ("tsc --watch &", &["node", "/usr/local/bin/tsc", "--watch"]),
            (
                "cd web && ./watch.sh $DIR &",
                &["/bin/bash", "-e", "./watch.sh", "/srv"],
            ),
            (
                "./dev.ts --port 80 &",
                &["node", "--loader", "tsx", "./dev.ts", "--port", "80"],
            ),
        ] {
            assert_eq!(still(command, args), 1, "{command}: {args:?}");
        }
        for (command, args) in [
            // A word of its own is in much that is not it.
            ("node", &["bash"][..]),
            ("bash build.sh", &["bash"]),
            ("ls", &["rg", "ls"]),
            ("./watch.sh a", &["/bin/sh", "./watch.sh", "b"]),
            ("tsc --watch", &["node", "/usr/local/bin/tsc", "--init"]),
            ("npm run dev", &["npm", "run", "development"]),
            ("", &["cat"]),
        ] {
            assert_eq!(still(command, args), 0, "{command}: {args:?}");
        }
    }

    /// Each command counts once, by its topmost process.
    #[test]
    fn what_a_command_started_is_part_of_it() {
        let ran = ["npm run dev", "sh -c vite"].map(|one| Ran::new(one.to_owned()));
        let runs = runs(&[
            (10, 1, &["agent"]),
            (11, 10, &["bash", "-c", "npm run dev"]),
            (12, 11, &["npm run dev"]),
            (13, 12, &["sh", "-c", "vite"]),
        ]);
        let still = |runs: &[Below]| still_run(&ran, runs, |_| false);
        assert_eq!(still(&runs), ["npm run dev"]);
        assert_eq!(still(&runs[3..]), ["sh -c vite"]);
        assert!(still(&runs[..1]).is_empty());
    }

    /// What a script left behind is named by what it was started as, but where a
    /// command says it; what it started is part of it.
    #[test]
    fn what_outlives_the_command_that_started_it_is_found() {
        let ran = ["./start.sh", "python3 b.py &"].map(|one| Ran::new(one.to_owned()));
        let runs = runs(&[
            (10, 1, &["agent"]),
            (11, 1, &["python3", "a.py", "--port", "80"]),
            (12, 11, &["python3", "worker.py"]),
            (13, 1, &["python3", "b.py"]),
            (14, 10, &["helper"]),
        ]);
        let left = |one: &Below| one.parent == 1 && one.id != 10;
        assert_eq!(
            still_run(&ran, &runs, left),
            ["python3 a.py --port 80", "python3 b.py &"]
        );
        assert_eq!(still_run(&ran, &runs, |_| false), ["python3 b.py &"]);
    }
}
